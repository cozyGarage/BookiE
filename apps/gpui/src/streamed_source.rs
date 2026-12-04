use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bookie_app_services::interactive_session::SpooledCursorPage;
use bookie_core::{ColumnInfo, MAX_QUERY_RESULT_BYTES, QueryResult, QueryRowSet};
use bookie_results::result_scan::ScanSource;
use bookie_results::stream_page_budget::StreamPageLease;
use bookie_results::stream_page_cache::{StreamPageCache, StreamTerminal};
use bookie_results::stream_page_validation::PageAppendError;
use bookie_results::stream_page_window::PageWindow;
use bookie_results::stream_result_spool::StreamResultSpool;
use tokio_util::sync::CancellationToken;

use crate::model::{Cell, ColumnMeta, Diff, FindResult, Predicate};
use crate::source::ResultSource;

type RetainedPage = (Arc<QueryResult>, StreamPageLease);

pub struct StreamedRows {
    pages: Vec<RetainedPage>,
    rows: Vec<(usize, usize)>,
}

impl QueryRowSet for StreamedRows {
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn row(&self, index: usize) -> Option<&[Cell]> {
        let (page, row) = *self.rows.get(index)?;
        self.pages.get(page)?.0.rows.get(row)
    }
}

struct State {
    cache: StreamPageCache,
    window: PageWindow<RetainedPage>,
    terminal: StreamTerminal<String>,
    truncated: bool,
}

pub struct StreamedSource {
    sql: String,
    columns: Vec<ColumnMeta>,
    schema: Vec<ColumnInfo>,
    spool: StreamResultSpool,
    state: Mutex<State>,
}

impl StreamedSource {
    pub fn create_spool() -> Result<StreamResultSpool, bookie_results::stream_result_spool::StreamResultSpoolError> {
        crate::source::spool_manager().create()
    }

    pub fn new(sql: String, schema: Vec<ColumnInfo>, spool: StreamResultSpool) -> Self {
        Self {
            sql,
            columns: schema.iter().map(crate::live::column_meta).collect(),
            schema,
            state: Mutex::new(State {
                cache: StreamPageCache::with_budget(spool.page_budget()),
                window: PageWindow::new(MAX_QUERY_RESULT_BYTES, 2),
                terminal: StreamTerminal::Loading,
                truncated: false,
            }),
            spool,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn append(&self, index: u64, page: SpooledCursorPage) -> Result<(), PageAppendError> {
        let mut state = self.state();
        if state.terminal != StreamTerminal::Loading {
            return Err(PageAppendError::StorageIncomplete);
        }
        if page.page.result.columns != self.schema {
            return Err(PageAppendError::SchemaChanged);
        }
        let truncated = page.page.result.truncated;
        state
            .cache
            .append_with_lease(index, page.page.result, page.spool_result.is_ok(), page.page.lease)?;
        state.truncated |= truncated;
        Ok(())
    }

    pub fn is_receiving(&self) -> bool {
        self.state().terminal == StreamTerminal::Loading
    }

    pub fn finish(&self, terminal: StreamTerminal<String>) {
        let mut state = self.state();
        if state.terminal != StreamTerminal::Loading {
            return;
        }
        state.terminal = if terminal == StreamTerminal::Complete
            && (state.truncated || !state.cache.complete_spool_available(&terminal, true))
        {
            StreamTerminal::Failed("The saved query result is incomplete".into())
        } else {
            terminal
        };
    }

    pub fn show_rows(&self, rows: &[u64]) {
        let mut state = self.state();
        let wanted = self.pages_to_load(&state, rows);
        state.window.show(&wanted);
    }

    pub fn snapshot_rows(&self, rows: &[u64]) -> Option<StreamedRows> {
        let state = self.state();
        let mut pages = Vec::new();
        let mut page_slots = HashMap::new();
        let mut selected = Vec::with_capacity(rows.len());
        for row in rows {
            let (page, offset) = state.cache.index().row(usize::try_from(*row).ok()?)?;
            let slot = if let Some(slot) = page_slots.get(&page) {
                *slot
            } else {
                let retained = state
                    .cache
                    .resident_pages()
                    .get_with_lease(page)
                    .or_else(|| state.window.get(page).cloned())?;
                let slot = pages.len();
                pages.push(retained);
                page_slots.insert(page, slot);
                slot
            };
            selected.push((slot, offset));
        }
        Some(StreamedRows { pages, rows: selected })
    }

    fn pages_to_load(&self, state: &State, rows: &[u64]) -> Vec<u64> {
        let resident = state.cache.resident_pages();
        let mut wanted = Vec::new();
        for row in rows.iter().filter_map(|row| usize::try_from(*row).ok()) {
            if let Some((page, _)) = state.cache.index().row(row)
                && !wanted.contains(&page)
                && resident.get_with_lease(page).is_none()
            {
                wanted.push(page);
            }
        }
        wanted
    }

    pub fn next_request(&self) -> Option<u64> {
        self.state().window.next_request()
    }

    pub fn retry_visible_pages(&self) {
        self.state().window.retry_visible();
    }

    pub fn visible_pages_unavailable(&self) -> bool {
        let state = self.state();
        state.window.has_failed() || state.window.has_deferred()
    }

    pub fn unavailable_row_label(&self, row: u64) -> &'static str {
        let state = self.state();
        let page = usize::try_from(row).ok().and_then(|row| state.cache.index().row(row));
        if let Some((index, _)) = page {
            if state.window.is_failed(index) {
                return "Page unavailable";
            }
            if state.window.is_deferred(index) {
                return "Waiting for result memory";
            }
        }
        "Loading page…"
    }

    pub async fn load_requested_page(&self, index: u64) {
        let Some(mut lease) = self.spool.page_budget().reserve(MAX_QUERY_RESULT_BYTES) else {
            self.state().window.defer(index);
            return;
        };
        let page = self
            .spool
            .load_page_retained(index, self.schema.clone(), lease.clone())
            .await;
        match page {
            Ok(page) if lease.resize_page(&page) => {
                let bytes = page.estimated_row_bytes();
                self.state().window.loaded(index, (page, lease), bytes);
            }
            _ => self.state().window.failed(index),
        }
    }

    pub fn fail_page_load(&self, index: u64) {
        self.state().window.failed(index);
    }

    fn scan(&self) -> Result<ScanSource, &'static str> {
        let (spool, schema, rows) = self
            .complete_spool()
            .ok_or("Wait for a complete result before scanning")?;
        Ok(ScanSource::new(spool.clone(), schema.to_vec(), rows as u64))
    }

    pub fn saved_export_pages(
        &self,
        runner: bookie_app_services::export_pages::PageRunner,
        cancel: CancellationToken,
    ) -> Option<
        impl FnMut() -> Result<Option<bookie_core::export::RowPage>, bookie_core::export::ExportError> + Send + use<>,
    > {
        let (spool, schema, rows) = self.complete_spool()?;
        Some(bookie_app_services::export_pages::spool_page_fetcher(
            spool.clone(),
            schema.to_vec(),
            rows,
            runner,
            cancel,
        ))
    }

    pub fn complete_spool(&self) -> Option<(&StreamResultSpool, &[ColumnInfo], usize)> {
        let state = self.state();
        state.cache.complete_spool_available(&state.terminal, true).then_some((
            &self.spool,
            &self.schema,
            state.cache.total_rows(),
        ))
    }
}

impl ResultSource for StreamedSource {
    fn streamed(&self) -> Option<&Self> {
        Some(self)
    }

    fn columns(&self) -> &[ColumnMeta] {
        &self.columns
    }

    fn origin(&self) -> String {
        let state = self.state();
        let rows = crate::counts::count_noun(state.cache.total_rows() as u64, "row", "rows");
        match &state.terminal {
            StreamTerminal::Loading => format!("Receiving · {rows} so far"),
            StreamTerminal::Complete => format!("Complete · {rows}"),
            StreamTerminal::Cancelled => format!("Canceled · {rows} received"),
            StreamTerminal::TimedOut => format!("Timed out · {rows} received"),
            StreamTerminal::Failed(reason) => format!("Incomplete · {rows} received · {reason}"),
        }
    }

    fn total(&self) -> u64 {
        self.state().cache.total_rows() as u64
    }

    fn executed_sql(&self) -> Option<&str> {
        Some(&self.sql)
    }

    fn is_partial(&self) -> bool {
        self.state().terminal != StreamTerminal::Complete
    }

    fn row(&self, index: u64) -> Vec<Cell> {
        self.available_row(index)
            .map(std::borrow::Cow::into_owned)
            .unwrap_or_default()
    }

    fn available_row(&self, index: u64) -> Option<std::borrow::Cow<'_, [Cell]>> {
        let mut row = Vec::new();
        self.visit_row_bounded(index, &mut |cells| row.extend_from_slice(cells))
            .then_some(std::borrow::Cow::Owned(row))
    }

    fn visit_row_bounded(&self, index: u64, visit: &mut dyn FnMut(&[Cell])) -> bool {
        let Ok(index) = usize::try_from(index) else {
            return false;
        };
        let (page, offset) = {
            let state = self.state();
            let Some((page, offset)) = state.cache.index().row(index) else {
                return false;
            };
            let page = state
                .cache
                .resident_pages()
                .get_with_lease(page)
                .or_else(|| state.window.get(page).cloned());
            (page, offset)
        };
        if let Some((page, _lease)) = page
            && let Some(row) = page.rows.get(offset)
        {
            visit(row);
            return true;
        }
        false
    }

    fn find(&self, query: &str, cap: usize, cancel: &CancellationToken) -> Result<FindResult, &'static str> {
        crate::source::find_in(&self.scan()?, query, cap, cancel)
    }

    fn filter(&self, predicate: &Predicate, cancel: &CancellationToken) -> Result<Vec<u32>, &'static str> {
        crate::source::filter_in(&self.scan()?, predicate, cancel)
    }

    fn compare(&self, _: bool, _: &CancellationToken) -> Result<Diff, &'static str> {
        Err("Compare is not available for a streamed result")
    }
}

#[cfg(test)]
#[path = "streamed_source_tests.rs"]
mod tests;
