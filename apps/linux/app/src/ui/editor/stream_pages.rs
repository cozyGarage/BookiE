#[cfg(test)]
use std::sync::Arc;
use std::sync::Weak;

use bookie_app_services::stream_result_spool::StreamResultSpool;
use bookie_core::{ColumnInfo, QueryResult};
pub(in crate::ui) use bookie_results::resident_pages::ResidentPageStore;

pub(super) use bookie_results::stream_page_validation::PageAppendError;

pub type StreamTerminal = bookie_results::stream_page_cache::StreamTerminal<super::StatementFailure>;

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
    pub(super) export: Option<bookie_results::stream_export::StreamExportRequest>,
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
        query: Option<bookie_results::stream_export::StreamExportQuery>,
    ) -> StreamedResult {
        self.snapshot_with_spool(terminal, query, 0, None)
    }

    pub(super) fn honest_terminal(&self, terminal: StreamTerminal) -> StreamTerminal {
        if matches!(terminal, StreamTerminal::Complete) && self.0.has_unspooled_page() {
            StreamTerminal::Failed(
                bookie_app_services::tr!(
                    "Temporary result storage was incomplete. The received rows remain available."
                )
                .into(),
            )
        } else {
            terminal
        }
    }

    pub(super) fn snapshot_with_spool(
        &mut self,
        terminal: StreamTerminal,
        query: Option<bookie_results::stream_export::StreamExportQuery>,
        generation: u64,
        spool: Option<StreamResultSpool>,
    ) -> StreamedResult {
        let terminal = self.honest_terminal(terminal);
        let pages = self.0.snapshot_for_terminal(&terminal, spool.is_some());
        let export = if self.0.complete_spool_available(&terminal, spool.is_some()) {
            query.zip(self.0.columns().map(<[_]>::to_vec)).map(|(query, columns)| {
                bookie_results::stream_export::StreamExportRequest {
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
}

pub(super) use bookie_results::stream_page_index::page_row_starts_from_counts;

#[cfg(test)]
#[path = "stream_pages_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "stream_pages/performance_tests.rs"]
mod performance_tests;
