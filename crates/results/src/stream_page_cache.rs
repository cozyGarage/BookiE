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

impl StreamPageSnapshot {
    pub fn page_for_row(&self, row: usize) -> Option<(u64, usize)> {
        if row >= self.total_rows {
            return None;
        }
        let position = row.checked_add(1)?;
        let page = self
            .page_row_starts
            .partition_point(|start| *start <= position)
            .checked_sub(1)?;
        let offset = position.checked_sub(*self.page_row_starts.get(page)?)?;
        (offset < *self.page_row_counts.get(page)?).then_some((u64::try_from(page).ok()?, offset))
    }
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
        if !spooled {
            self.unspooled_page = Some(index);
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
            page_row_starts: self.index.row_starts().to_vec(),
            retained_rows: self.retained_rows,
            columns: self.columns.clone().unwrap_or_default(),
            total_pages: self.index.total_pages(),
            total_rows: self.index.total_rows(),
            resident_pages: self.resident_pages.clone(),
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
        assert_eq!(snapshot.page_for_row(0), Some((0, 0)));
        assert_eq!(snapshot.page_for_row(1), Some((0, 1)));
        assert_eq!(snapshot.page_for_row(2), Some((1, 0)));
        assert_eq!(snapshot.page_for_row(3), None);
        drop(first);
        drop(second);
        cache.release_spooled_pages();
        assert!(snapshot.pages.iter().all(|page| page.upgrade().is_none()));
        assert_eq!(budget.used_bytes(), 0);
    }

    #[test]
    fn row_lookup_skips_empty_pages_and_rejects_out_of_range_rows() {
        let mut cache = StreamPageCache::default();
        cache.append(0, Arc::new(page(numbered(0, 1)))).unwrap();
        cache.append(1, Arc::new(page(vec![]))).unwrap();
        cache.append(2, Arc::new(page(numbered(1, 2)))).unwrap();
        let snapshot = cache.snapshot();
        assert_eq!(snapshot.page_for_row(0), Some((0, 0)));
        assert_eq!(snapshot.page_for_row(1), Some((2, 0)));
        assert_eq!(snapshot.page_for_row(2), Some((2, 1)));
        assert_eq!(snapshot.page_for_row(3), None);
        assert_eq!(snapshot.page_for_row(usize::MAX), None);
    }
}
