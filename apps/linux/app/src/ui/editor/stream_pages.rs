use bookie_app_services::stream_result_spool::StreamResultSpool;
#[cfg(test)]
use bookie_core::{ColumnInfo, QueryResult};
pub(in crate::ui) use bookie_results::resident_pages::ResidentPageStore;
#[cfg(test)]
use std::sync::{Arc, Weak};

pub(super) use bookie_results::stream_page_validation::PageAppendError;

pub type StreamTerminal = bookie_results::stream_page_cache::StreamTerminal<super::StatementFailure>;

pub type StreamedResult = bookie_results::streamed_result::StreamedResult<super::StatementFailure>;

fn storage_failure() -> super::StatementFailure {
    bookie_app_services::tr!("Temporary result storage was incomplete. The received rows remain available.").into()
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
            StreamTerminal::Failed(storage_failure())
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
        self.0
            .snapshot_result(terminal, query, generation, spool, storage_failure)
    }
}

pub(super) use bookie_results::stream_page_index::page_row_starts_from_counts;

#[cfg(test)]
#[path = "stream_pages_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "stream_pages/performance_tests.rs"]
mod performance_tests;
