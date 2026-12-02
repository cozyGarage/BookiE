use std::collections::VecDeque;
use std::sync::{Arc, Weak};

use crate::resident_pages::ResidentPageStore;
use crate::stream_page_validation::PageAppendError;
use bookie_core::{ColumnInfo, MAX_QUERY_RESULT_BYTES, QueryResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamTerminal<Failure> {
    Loading,
    Complete,
    Cancelled,
    TimedOut,
    Failed(Failure),
}

pub struct StreamPageCache {
    pages: VecDeque<(u64, Arc<QueryResult>, usize, crate::stream_page_budget::StreamPageLease)>,
    retained_bytes: usize,
    columns: Option<Vec<ColumnInfo>>,
    index: crate::stream_page_validation::StreamPageIndex,
    retained_rows: usize,
    resident_pages: ResidentPageStore,
    unspooled_page: Option<u64>,
    page_budget: crate::stream_page_budget::StreamPageBudget,
}

#[derive(Clone)]
pub struct StreamPageSnapshot {
    pub pages: Vec<Weak<QueryResult>>,
    pub page_indices: Vec<u64>,
    pub page_row_counts: Vec<usize>,
    pub page_row_starts: Vec<usize>,
    pub retained_rows: usize,
    pub columns: Vec<ColumnInfo>,
    pub total_pages: u64,
    pub total_rows: usize,
    pub resident_pages: ResidentPageStore,
}

impl Default for StreamPageCache {
    fn default() -> Self {
        Self::with_budget(crate::stream_page_budget::StreamPageBudget::default())
    }
}

impl StreamPageCache {
    pub fn with_budget(page_budget: crate::stream_page_budget::StreamPageBudget) -> Self {
        Self {
            pages: VecDeque::new(),
            retained_bytes: 0,
            columns: None,
            index: Default::default(),
            retained_rows: 0,
            resident_pages: ResidentPageStore::with_budget(page_budget.clone()),
            unspooled_page: None,
            page_budget,
        }
    }

    pub fn append(&mut self, index: u64, result: Arc<QueryResult>) -> Result<(), PageAppendError> {
        self.append_with_storage_status(index, result, true)
    }

    pub fn append_with_storage_status(
        &mut self,
        index: u64,
        result: Arc<QueryResult>,
        spooled: bool,
    ) -> Result<(), PageAppendError> {
        let lease = self.page_budget.retain(&result);
        self.append_with_optional_lease(index, result, spooled, lease)
    }

    pub fn append_with_lease(
        &mut self,
        index: u64,
        result: Arc<QueryResult>,
        spooled: bool,
        lease: crate::stream_page_budget::StreamPageLease,
    ) -> Result<(), PageAppendError> {
        self.append_with_optional_lease(index, result, spooled, Some(lease))
    }

    fn append_with_optional_lease(
        &mut self,
        index: u64,
        result: Arc<QueryResult>,
        spooled: bool,
        lease: Option<crate::stream_page_budget::StreamPageLease>,
    ) -> Result<(), PageAppendError> {
        if self.has_unspooled_page() {
            return Err(PageAppendError::StorageIncomplete);
        }
        if lease.is_none() && !spooled {
            crate::stream_page_validation::validate_page(
                index,
                self.index.next_page(),
                self.columns.as_deref(),
                &result,
            )?;
            return Err(PageAppendError::RetentionLimit);
        }
        let empty = self.index.accept(index, self.columns.as_deref(), &result)?;
        if self.columns.is_none() {
            self.columns = Some(result.columns.clone());
        }
        if !spooled {
            self.unspooled_page = Some(index);
        }
        if empty {
            return Ok(());
        }
        let bytes = result.estimated_row_bytes();
        let Some(lease) = lease else {
            return Ok(());
        };
        self.retained_rows = self.retained_rows.saturating_add(result.rows.len());
        self.retained_bytes = self.retained_bytes.saturating_add(bytes);
        self.resident_pages.insert(index, result.clone(), lease.clone(), true);
        self.pages.push_back((index, result, bytes, lease));
        while self.pages.len() > 1 && self.retained_bytes > MAX_QUERY_RESULT_BYTES {
            if let Some((retired_index, retired, bytes, _lease)) = self.pages.pop_front() {
                self.resident_pages.remove(retired_index);
                self.retained_bytes = self.retained_bytes.saturating_sub(bytes);
                self.retained_rows = self.retained_rows.saturating_sub(retired.rows.len());
            }
        }
        Ok(())
    }

    pub fn pages(&self) -> &VecDeque<(u64, Arc<QueryResult>, usize, crate::stream_page_budget::StreamPageLease)> {
        &self.pages
    }

    pub fn first_page(&self) -> u64 {
        self.pages
            .front()
            .map_or(self.index.next_page(), |(index, _, _, _)| *index)
    }

    pub fn total_rows(&self) -> usize {
        self.index.total_rows()
    }

    pub fn columns(&self) -> Option<&[ColumnInfo]> {
        self.columns.as_deref()
    }

    pub fn has_unspooled_page(&self) -> bool {
        self.unspooled_page.is_some()
    }

    pub fn complete_spool_available<Failure>(&self, terminal: &StreamTerminal<Failure>, has_spool: bool) -> bool {
        matches!(terminal, StreamTerminal::Complete)
            && has_spool
            && self.columns.is_some()
            && !self.has_unspooled_page()
    }

    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }
    pub fn retained_rows(&self) -> usize {
        self.retained_rows
    }
    pub fn index(&self) -> &crate::stream_page_validation::StreamPageIndex {
        &self.index
    }
    pub fn resident_pages(&self) -> &ResidentPageStore {
        &self.resident_pages
    }

    pub fn snapshot(&self) -> StreamPageSnapshot {
        StreamPageSnapshot {
            pages: self.pages.iter().map(|(_, page, _, _)| Arc::downgrade(page)).collect(),
            page_indices: self.pages.iter().map(|(index, _, _, _)| *index).collect(),
            page_row_counts: self.index.row_counts().to_vec(),
            page_row_starts: self.index.row_starts().collect(),
            retained_rows: self.retained_rows,
            columns: self.columns.clone().unwrap_or_default(),
            total_pages: self.index.total_pages(),
            total_rows: self.index.total_rows(),
            resident_pages: self.resident_pages.clone(),
        }
    }

    pub fn snapshot_for_terminal<Failure>(
        &mut self,
        terminal: &StreamTerminal<Failure>,
        has_spool: bool,
    ) -> StreamPageSnapshot {
        if !matches!(terminal, StreamTerminal::Loading) && has_spool {
            self.release_spooled_pages();
        }
        self.snapshot()
    }

    pub fn snapshot_result<Failure>(
        &mut self,
        terminal: StreamTerminal<Failure>,
        query: Option<crate::stream_export::StreamExportQuery>,
        generation: u64,
        spool: Option<crate::stream_result_spool::StreamResultSpool>,
        storage_failure: impl FnOnce() -> Failure,
    ) -> crate::streamed_result::StreamedResult<Failure> {
        let terminal = if matches!(terminal, StreamTerminal::Complete) && self.has_unspooled_page() {
            StreamTerminal::Failed(storage_failure())
        } else {
            terminal
        };
        let pages = self.snapshot_for_terminal(&terminal, spool.is_some());
        let export = if self.complete_spool_available(&terminal, spool.is_some()) {
            query.zip(self.columns().map(<[_]>::to_vec)).map(|(query, columns)| {
                crate::stream_export::StreamExportRequest {
                    query,
                    columns,
                    spool: spool.clone(),
                    total_rows: self.index.total_rows(),
                    current_page: None,
                    filtered: false,
                }
            })
        } else {
            None
        };
        crate::streamed_result::StreamedResult {
            pages: pages.pages,
            page_indices: pages.page_indices,
            page_row_counts: pages.page_row_counts,
            page_row_starts: pages.page_row_starts,
            retained_rows: pages.retained_rows,
            columns: pages.columns,
            total_pages: pages.total_pages,
            total_rows: pages.total_rows,
            terminal,
            export,
            generation,
            spool,
            resident_pages: pages.resident_pages,
        }
    }
    pub fn release_spooled_pages(&mut self) {
        let keep_index = self.unspooled_page;
        let mut retained = VecDeque::new();
        let mut retained_bytes = 0;
        let mut retained_rows = 0;
        while let Some((index, page, bytes, lease)) = self.pages.pop_front() {
            if Some(index) == keep_index {
                retained_bytes = bytes;
                retained_rows = page.rows.len();
                retained.push_back((index, page, bytes, lease));
            } else {
                self.resident_pages.remove(index);
            }
        }
        self.pages = retained;
        self.retained_bytes = retained_bytes;
        self.retained_rows = retained_rows;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::result_test_support::{numbered, page};
    use crate::stream_page_budget::StreamPageBudget;

    #[test]
    fn no_page_can_follow_an_unspooled_page() {
        let mut cache = StreamPageCache::default();
        let first = Arc::new(page(numbered(0, 1)));
        cache.append_with_storage_status(0, first.clone(), false).unwrap();
        let next = Arc::new(page(numbered(1, 1)));
        assert_eq!(
            cache.append_with_storage_status(1, next.clone(), true),
            Err(PageAppendError::StorageIncomplete)
        );
        assert_eq!(
            cache.append_with_storage_status(1, next, false),
            Err(PageAppendError::StorageIncomplete)
        );
        assert_eq!(cache.total_rows(), 1);
        let snapshot = cache.snapshot_for_terminal(&StreamTerminal::<()>::Failed(()), true);
        assert_eq!(snapshot.page_indices, [0]);
        assert_eq!(snapshot.page_row_counts, [1]);
        assert!(snapshot.pages[0].upgrade().is_some());
    }

    #[test]
    fn result_snapshots_only_expose_export_for_complete_spooled_results() {
        let manager = crate::stream_result_spool::StreamResultSpoolManager::default();
        let spool = manager.create().unwrap();
        let page = Arc::new(page(numbered(0, 1)));
        spool.append_page_sync(0, &page).unwrap();
        let query = crate::stream_export::StreamExportQuery {
            driver_id: "postgres".into(),
            suggested_name: "result".into(),
        };
        let mut cache = StreamPageCache::default();
        cache.append(0, page.clone()).unwrap();
        let loading = cache.snapshot_result(
            StreamTerminal::Loading,
            Some(query.clone()),
            1,
            Some(spool.clone()),
            || (),
        );
        assert!(loading.export.is_none());
        let complete = cache.snapshot_result(
            StreamTerminal::Complete,
            Some(query.clone()),
            2,
            Some(spool.clone()),
            || (),
        );
        assert_eq!(complete.export.unwrap().total_rows, 1);
        assert_eq!(complete.generation, 2);

        let mut incomplete = StreamPageCache::default();
        incomplete.append_with_storage_status(0, page, false).unwrap();
        let result =
            incomplete.snapshot_result(StreamTerminal::Complete, Some(query), 3, Some(spool), || "missing page");
        assert_eq!(result.terminal, StreamTerminal::Failed("missing page"));
        assert!(result.export.is_none());
        assert_eq!(result.retained_rows, 1);
    }

    #[test]
    fn an_empty_unspooled_page_is_still_incomplete() {
        let mut cache = StreamPageCache::default();
        cache
            .append_with_storage_status(0, Arc::new(page(vec![])), false)
            .unwrap();
        assert!(cache.has_unspooled_page());
        assert!(!cache.complete_spool_available(&StreamTerminal::<()>::Complete, true));
        assert_eq!(cache.total_rows(), 0);
    }

    #[test]
    fn complete_export_requires_a_spool_and_a_complete_stream() {
        let mut cache = StreamPageCache::default();
        assert!(!cache.complete_spool_available(&StreamTerminal::<()>::Complete, true));
        cache.append(0, Arc::new(page(numbered(0, 1)))).unwrap();
        assert!(cache.complete_spool_available(&StreamTerminal::<()>::Complete, true));
        assert!(!cache.complete_spool_available(&StreamTerminal::<()>::Complete, false));
        assert!(!cache.complete_spool_available(&StreamTerminal::<()>::Loading, true));
        assert!(!cache.complete_spool_available(&StreamTerminal::<()>::Cancelled, true));
        assert!(!cache.complete_spool_available(&StreamTerminal::Failed(()), true));
    }

    #[test]
    fn a_complete_empty_result_can_be_exported_after_its_page_is_spooled() {
        let mut cache = StreamPageCache::default();
        cache.append(0, Arc::new(page(vec![]))).unwrap();
        assert!(cache.complete_spool_available(&StreamTerminal::<()>::Complete, true));
        assert_eq!(cache.total_rows(), 0);
    }

    #[test]
    fn terminal_snapshot_releases_only_spooled_pages_after_loading() {
        let mut cache = StreamPageCache::default();
        let first = Arc::new(page(numbered(0, 2)));
        let unspooled = Arc::new(page(numbered(2, 1)));
        cache.append(0, first.clone()).unwrap();
        cache.append_with_storage_status(1, unspooled.clone(), false).unwrap();
        drop(first);
        drop(unspooled);

        let loading = cache.snapshot_for_terminal(&StreamTerminal::<()>::Loading, true);
        assert_eq!(loading.page_indices, [0, 1]);
        let without_spool = cache.snapshot_for_terminal(&StreamTerminal::<()>::Complete, false);
        assert_eq!(without_spool.page_indices, [0, 1]);
        let finished = cache.snapshot_for_terminal(&StreamTerminal::<()>::Cancelled, true);
        assert_eq!(finished.page_indices, [1]);
        assert_eq!(finished.page_row_counts, [2, 1]);
        assert_eq!(finished.total_rows, 3);
        assert!(loading.pages[0].upgrade().is_none());
        assert!(loading.pages[1].upgrade().is_some());
    }

    #[test]
    fn snapshot_keeps_page_index_and_releases_owners() {
        let budget = StreamPageBudget::new(1024 * 1024);
        let mut cache = StreamPageCache::with_budget(budget.clone());
        let first = Arc::new(page(numbered(0, 2)));
        let second = Arc::new(page(numbered(2, 1)));
        cache.append(0, first.clone()).unwrap();
        cache.append(1, second.clone()).unwrap();
        let snapshot = cache.snapshot();
        assert_eq!(snapshot.page_row_counts, [2, 1]);
        assert_eq!(snapshot.page_row_starts, [1, 3]);
        assert_eq!(snapshot.total_rows, 3);
        assert_eq!(snapshot.page_indices, [0, 1]);
        drop(first);
        drop(second);
        cache.release_spooled_pages();
        assert!(snapshot.pages.iter().all(|page| page.upgrade().is_none()));
        assert_eq!(budget.used_bytes(), 0);
    }
}
