use std::sync::{Arc, Weak};

use bookie_app_services::stream_result_spool::StreamResultSpool;
use bookie_core::{ColumnInfo, QueryResult};
pub(in crate::ui) use bookie_results::resident_pages::ResidentPageStore;

pub(super) use bookie_results::stream_page_validation::PageAppendError;

#[derive(Debug, Clone)]
pub enum StreamTerminal {
    Loading,
    Complete,
    Cancelled,
    TimedOut,
    Failed(super::StatementFailure),
}

#[derive(Debug, Clone)]
pub struct StreamedResult {
    pub(super) pages: Vec<Weak<QueryResult>>,
    pub(super) page_indices: Vec<u64>,
    pub(super) page_row_counts: Vec<usize>,
    pub(super) page_row_starts: Vec<usize>,
    pub(super) retained_rows: usize,
    pub(super) columns: Vec<ColumnInfo>,
    pub(super) total_pages: u64,
    pub(super) total_rows: usize,
    pub(super) terminal: StreamTerminal,
    pub(super) export: Option<crate::ui::export_dialog::StreamExportRequest>,
    pub(super) generation: u64,
    pub(super) spool: Option<StreamResultSpool>,
    pub(super) resident_pages: ResidentPageStore,
}

#[cfg(test)]
pub(in crate::ui) fn resident_pages_from(
    pages: impl IntoIterator<Item = (u64, Arc<QueryResult>)>,
) -> ResidentPageStore {
    let store = ResidentPageStore::default();
    for (index, page) in pages {
        let lease = store.retain(&page).expect("test page fits the result budget");
        store.insert(index, page, lease, true);
    }
    store
}

#[derive(Default)]
pub(super) struct StreamPageCache(bookie_results::stream_page_cache::StreamPageCache);

impl std::ops::Deref for StreamPageCache {
    type Target = bookie_results::stream_page_cache::StreamPageCache;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for StreamPageCache {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl StreamPageCache {
    pub(super) fn with_budget(budget: bookie_results::stream_page_budget::StreamPageBudget) -> Self {
        Self(bookie_results::stream_page_cache::StreamPageCache::with_budget(budget))
    }
    #[cfg(test)]
    pub(super) fn snapshot(
        &mut self,
        terminal: StreamTerminal,
        query: Option<crate::ui::export_dialog::StreamExportQuery>,
    ) -> StreamedResult {
        self.snapshot_with_spool(terminal, query, 0, None)
    }

    pub(super) fn snapshot_with_spool(
        &mut self,
        terminal: StreamTerminal,
        query: Option<crate::ui::export_dialog::StreamExportQuery>,
        generation: u64,
        spool: Option<StreamResultSpool>,
    ) -> StreamedResult {
        if !matches!(&terminal, StreamTerminal::Loading) && spool.is_some() {
            self.0.release_spooled_pages();
        }
        let export = if matches!(terminal, StreamTerminal::Complete) && spool.is_some() {
            query.zip(self.0.columns().map(<[_]>::to_vec)).map(|(query, columns)| {
                crate::ui::export_dialog::StreamExportRequest {
                    query,
                    columns,
                    spool: spool.clone(),
                    total_rows: self.0.index().total_rows(),
                    current_page: None,
                    filtered: false,
                }
            })
        } else {
            None
        };
        StreamedResult {
            pages: self
                .0
                .pages()
                .iter()
                .map(|(_, page, _, _)| Arc::downgrade(page))
                .collect(),
            page_indices: self.0.pages().iter().map(|(index, _, _, _)| *index).collect(),
            page_row_counts: self.0.index().row_counts().to_vec(),
            page_row_starts: self.0.index().row_starts().to_vec(),
            retained_rows: self.0.retained_rows(),
            columns: self.0.columns().map(<[_]>::to_vec).unwrap_or_default(),
            total_pages: self.0.index().total_pages(),
            total_rows: self.0.index().total_rows(),
            terminal,
            export,
            generation,
            spool,
            resident_pages: self.0.resident_pages().clone(),
        }
    }
}

pub(super) fn page_row_starts_from_counts(page_row_counts: &[usize]) -> Vec<usize> {
    let mut total_rows = 0usize;
    page_row_counts
        .iter()
        .map(|count| {
            let start = total_rows.saturating_add(1);
            total_rows = total_rows.saturating_add(*count);
            start
        })
        .collect()
}

#[cfg(test)]
#[path = "stream_pages_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "stream_pages/performance_tests.rs"]
mod performance_tests;
