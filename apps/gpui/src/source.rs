use bookie_app_services::service_runtime::block_on;
use std::sync::{Arc, Mutex};

pub use bookie_app_services::write_capabilities::WriteOperation;
use bookie_core::{
    FilterValueKind, ObjectWriteCapabilities, QueryResult, QueryRows, Value, WriteCapability, filter_value_kind,
};
use bookie_results::result_compare::{CompareError, CompareInput, CompareReport, CompareRequest, compare_results};
use bookie_results::result_find::{FindError, find_matches_with_cap};
use bookie_results::result_predicate::{CellTally, ColumnScope, ResultPredicate};
use bookie_results::result_scan::{ScanProgress, ScanSource, scan_pages};
use bookie_results::stream_result_spool::StreamResultSpoolManager;
use bookie_results::text_match::TextMatchOptions;
use std::sync::OnceLock;
use tokio_util::sync::CancellationToken;

use crate::core_bridge::column_infos;
use crate::model::{
    Cell, CellText, ColumnMeta, Diff, DiffRow, DiffSummary, FindResult, MAX_DIFF_ROWS, Op, PAGE_ROWS, Predicate,
    right_row, row_at, synthetic_columns,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewAccess {
    Editable,
    NoInsert(String),
    ReadOnly(String),
}

impl ViewAccess {
    pub fn edit_refusal(&self) -> Option<String> {
        match self {
            Self::ReadOnly(reason) => Some(format!("This view cannot be edited: {reason}")),
            Self::Editable | Self::NoInsert(_) => None,
        }
    }

    pub fn insert_refusal(&self) -> Option<String> {
        match self {
            Self::NoInsert(reason) => Some(reason.clone()),
            Self::Editable | Self::ReadOnly(_) => self.edit_refusal(),
        }
    }
}

pub trait ResultSource: Send + Sync + 'static {
    fn streamed(&self) -> Option<&crate::streamed_source::StreamedSource> {
        None
    }

    fn rows_are_stable(&self) -> bool {
        false
    }
    fn columns(&self) -> &[ColumnMeta];
    fn column_nullable(&self, _column: usize) -> Option<bool> {
        None
    }
    fn editable(&self) -> bool {
        false
    }
    fn write_capabilities(&self) -> Option<&ObjectWriteCapabilities> {
        None
    }
    fn table_mutable(&self) -> bool {
        self.editable()
    }
    fn operation_not_denied(&self, operation: WriteOperation) -> bool {
        self.write_capabilities().is_none_or(|capabilities| {
            bookie_app_services::write_capabilities::operation_not_denied(capabilities, operation)
        })
    }
    fn write_capability(&self, operation: WriteOperation) -> Option<&WriteCapability> {
        let capabilities = self.write_capabilities()?;
        Some(match operation {
            WriteOperation::Insert => &capabilities.insert,
            WriteOperation::Update => &capabilities.update,
            WriteOperation::Delete => &capabilities.delete,
        })
    }
    fn update_column_not_denied(&self, column: usize) -> bool {
        let Some(meta) = self.columns().get(column) else {
            return false;
        };
        self.write_capability(WriteOperation::Update)
            .is_none_or(|capability| bookie_app_services::write_capabilities::column_not_denied(capability, &meta.name))
    }
    fn insert_column_not_denied(&self, name: &str) -> bool {
        self.write_capability(WriteOperation::Insert)
            .is_none_or(|capability| bookie_app_services::write_capabilities::column_not_denied(capability, name))
    }
    fn view_access(&self) -> Option<&ViewAccess> {
        None
    }
    fn origin(&self) -> String {
        "Synthetic data · no database connection".into()
    }
    fn total(&self) -> u64;
    fn estimated_retained_bytes(&self) -> usize {
        0
    }
    fn executed_sql(&self) -> Option<&str> {
        None
    }
    fn load_elapsed(&self) -> Option<std::time::Duration> {
        None
    }
    fn is_partial(&self) -> bool {
        false
    }
    fn snapshot_consistent(&self) -> bool {
        false
    }
    fn row(&self, index: u64) -> Vec<Cell>;
    fn row_ref(&self, _index: u64) -> Option<&[Cell]> {
        None
    }
    fn visit_row_bounded(&self, index: u64, visit: &mut dyn FnMut(&[Cell])) -> bool {
        if let Some(row) = self.row_ref(index) {
            visit(row);
            true
        } else {
            false
        }
    }
    fn available_row(&self, index: u64) -> Option<std::borrow::Cow<'_, [Cell]>> {
        (index < self.total()).then(|| {
            self.row_ref(index)
                .map_or_else(|| std::borrow::Cow::Owned(self.row(index)), std::borrow::Cow::Borrowed)
        })
    }

    fn find(&self, query: &str, cap: usize, cancel: &CancellationToken) -> Result<FindResult, &'static str>;
    fn filter(&self, predicate: &Predicate, cancel: &CancellationToken) -> Result<Vec<u32>, &'static str>;
    fn compare(&self, keyed: bool, cancel: &CancellationToken) -> Result<Diff, &'static str>;
}

pub type Source = Arc<dyn ResultSource>;

pub const MAX_QUERY_BYTES: usize = 256;

pub struct Synthetic {
    total: u64,
    columns: Vec<ColumnMeta>,
    scan: Mutex<Option<ScanSource>>,
}

impl Synthetic {
    pub fn new(total: u64) -> Self {
        Self {
            total,
            columns: synthetic_columns(),
            scan: Mutex::new(None),
        }
    }

    fn scan(&self, cancel: &CancellationToken) -> Result<ScanSource, &'static str> {
        if cancel.is_cancelled() {
            return Err("canceled the operation");
        }
        let mut scan = self
            .scan
            .lock()
            .map_err(|_| "the result could not be prepared for scanning")?;
        if let Some(scan) = scan.as_ref() {
            return Ok(scan.clone());
        }
        let created = spool_rows_from((0..self.total).map(row_at), cancel)?;
        *scan = Some(created.clone());
        Ok(created)
    }
}

pub(crate) fn spool_manager() -> StreamResultSpoolManager {
    static MANAGER: OnceLock<StreamResultSpoolManager> = OnceLock::new();
    MANAGER.get_or_init(StreamResultSpoolManager::from_environment).clone()
}

fn spool_rows_from(
    rows: impl Iterator<Item = Vec<Value>>,
    cancel: &CancellationToken,
) -> Result<ScanSource, &'static str> {
    let spool = spool_manager()
        .create()
        .map_err(|_| "the result could not be prepared for scanning")?;
    let columns = column_infos();
    let mut page: Vec<Vec<Value>> = Vec::new();
    let mut page_index = 0_u64;
    let mut count = 0_u64;
    let flush = |page: &mut Vec<Vec<Value>>, page_index: &mut u64| -> Result<(), &'static str> {
        let rows = QueryResult {
            columns: columns.clone(),
            rows: QueryRows::from_rows(std::mem::take(page)),
            truncated: false,
        };
        block_on(async {
            spool
                .append_page(*page_index, Arc::new(rows))
                .await
                .map_err(|error| error.to_string())
        })
        .map_err(|_| "the result could not be prepared for scanning")?;
        *page_index += 1;
        Ok(())
    };
    for row in rows {
        if cancel.is_cancelled() {
            return Err("canceled the operation");
        }
        page.push(row);
        count += 1;
        if page.len() as u64 == PAGE_ROWS {
            flush(&mut page, &mut page_index)?;
        }
    }
    if !page.is_empty() {
        flush(&mut page, &mut page_index)?;
    }
    Ok(ScanSource::new(spool, columns, count))
}

enum Equality {
    Typed(bookie_results::result_predicate::PreparedPredicate),
    Displayed { column: usize, text: String, negate: bool },
}

fn equality(
    column_count: usize,
    kind: Option<FilterValueKind>,
    predicate: &Predicate,
) -> Result<Equality, &'static str> {
    let negate = predicate.op == Op::NotEquals;
    let typed = match kind {
        None | Some(FilterValueKind::Text) => Err(()),
        Some(kind) => {
            crate::core_bridge::parse_edit(crate::core_bridge::edit_kind(kind), &predicate.text).map_err(|_| ())
        }
    };
    match typed {
        Ok(value) => {
            let result = if negate {
                ResultPredicate::NotEquals {
                    column: predicate.column,
                    value,
                }
            } else {
                ResultPredicate::Equals {
                    column: predicate.column,
                    value,
                }
            };
            result
                .prepare(column_count)
                .map(Equality::Typed)
                .map_err(|_| "this filter cannot be applied exactly")
        }
        Err(_) => Ok(Equality::Displayed {
            column: predicate.column,
            text: predicate.text.clone(),
            negate,
        }),
    }
}

fn displayed_equals(cells: &[Value], column: usize, text: &str, negate: bool) -> bool {
    let equal = match cells.get(column) {
        Some(Value::Null) | None => false,
        Some(cell) => cell.display() == text,
    };
    equal != negate
}

fn contains(column: Option<usize>, needle: &str) -> ResultPredicate {
    ResultPredicate::Contains {
        scope: column.map_or(ColumnScope::Any, ColumnScope::Column),
        needle: needle.to_string(),
        options: TextMatchOptions::default(),
    }
}

impl ResultSource for Synthetic {
    fn rows_are_stable(&self) -> bool {
        true
    }
    fn columns(&self) -> &[ColumnMeta] {
        &self.columns
    }

    fn editable(&self) -> bool {
        true
    }

    fn total(&self) -> u64 {
        self.total
    }

    fn row(&self, index: u64) -> Vec<Cell> {
        row_at(index)
    }

    fn visit_row_bounded(&self, index: u64, visit: &mut dyn FnMut(&[Cell])) -> bool {
        if index >= self.total {
            return false;
        }
        visit(&row_at(index));
        true
    }

    fn find(&self, query: &str, cap: usize, cancel: &CancellationToken) -> Result<FindResult, &'static str> {
        find_in(&self.scan(cancel)?, query, cap, cancel)
    }

    fn filter(&self, predicate: &Predicate, cancel: &CancellationToken) -> Result<Vec<u32>, &'static str> {
        filter_in(&self.scan(cancel)?, predicate, cancel)
    }

    fn compare(&self, keyed: bool, cancel: &CancellationToken) -> Result<Diff, &'static str> {
        if cancel.is_cancelled() {
            return Err("canceled the comparison");
        }
        let left = self.scan(cancel)?;
        let right = spool_rows_from((0..self.total).filter_map(right_row), cancel)?;
        let request = CompareRequest {
            left: CompareInput::Spool(left),
            right: CompareInput::Spool(right),
            key_columns: if keyed { vec!["value".into()] } else { Vec::new() },
        };
        let report = compare_results(&request, cancel, &ScanProgress::default()).map_err(compare_message)?;
        Ok(diff_view(&report, keyed))
    }
}

fn validate_find(query: &str, cap: usize) -> Result<(), &'static str> {
    if cap == 0 || cap > bookie_results::result_find::MAX_FIND_MATCHES {
        return Err("match cap exceeds the prototype limit");
    }
    if query.is_empty() || query.len() > MAX_QUERY_BYTES {
        return Err("invalid search text");
    }
    Ok(())
}

pub(crate) fn find_buffered_rows(
    rows: &QueryRows,
    column_count: usize,
    query: &str,
    cap: usize,
    cancel: &CancellationToken,
) -> Result<FindResult, &'static str> {
    validate_find(query, cap)?;
    let predicate = contains(None, query)
        .prepare(column_count)
        .map_err(|error| find_message(error.into()))?;
    let mut tally = CellTally::default();
    let mut matches = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err("canceled the search");
        }
        if !predicate.matches(row, &mut tally) {
            continue;
        }
        if matches.len() == cap {
            return Ok(FindResult {
                matches,
                capped: true,
                scanned: index as u64 + 1,
            });
        }
        matches.push(index as u64);
    }
    if cancel.is_cancelled() {
        return Err("canceled the search");
    }
    Ok(FindResult {
        matches,
        capped: false,
        scanned: rows.len() as u64,
    })
}

pub fn find_in(
    scan: &ScanSource,
    query: &str,
    cap: usize,
    cancel: &CancellationToken,
) -> Result<FindResult, &'static str> {
    validate_find(query, cap)?;
    let report = find_matches_with_cap(scan, contains(None, query), cancel, &ScanProgress::default(), cap)
        .map_err(find_message)?;
    Ok(FindResult {
        matches: report.matches.iter().map(|hit| hit.absolute_row).collect(),
        capped: report.capped,
        scanned: report.rows_scanned,
    })
}

fn prepare_filter(
    column_count: usize,
    kind: Option<FilterValueKind>,
    predicate: &Predicate,
) -> Result<impl Fn(&[Value], &mut CellTally) -> bool, &'static str> {
    let rules = predicate
        .rules
        .as_ref()
        .map(|filter| {
            ResultPredicate::Rules {
                rules: filter.rules.clone(),
                any: filter.any,
            }
            .prepare(column_count)
            .map_err(|_| "these conditions cannot be applied to this result")
        })
        .transpose()?;
    let (contains, equality) = match predicate.op {
        _ if rules.is_some() => (None, None),
        Op::Contains => (
            Some(
                contains(Some(predicate.column), &predicate.text)
                    .prepare(column_count)
                    .map_err(|_| "this filter cannot be applied exactly")?,
            ),
            None,
        ),
        Op::Equals | Op::NotEquals => (None, Some(equality(column_count, kind, predicate)?)),
    };
    Ok(move |cells: &[Value], tally: &mut CellTally| match &equality {
        _ if rules.is_some() => rules.as_ref().is_some_and(|prepared| prepared.matches(cells, tally)),
        Some(Equality::Typed(prepared)) => prepared.matches(cells, tally),
        Some(Equality::Displayed { column, text, negate }) => displayed_equals(cells, *column, text, *negate),
        None => contains.as_ref().is_some_and(|prepared| prepared.matches(cells, tally)),
    })
}

pub(crate) fn filter_buffered_rows(
    result: &QueryResult,
    predicate: &Predicate,
    cancel: &CancellationToken,
) -> Result<Vec<u32>, &'static str> {
    let kind = result.columns.get(predicate.column).map(filter_value_kind);
    let matches = prepare_filter(result.columns.len(), kind, predicate)?;
    let mut tally = CellTally::default();
    let mut kept = Vec::new();
    for (index, row) in result.rows.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err("canceled the filter");
        }
        if matches(row, &mut tally) {
            kept.push(u32::try_from(index).map_err(|_| "the filter found too many rows")?);
        }
    }
    if cancel.is_cancelled() {
        return Err("canceled the filter");
    }
    Ok(kept)
}

pub fn filter_in(
    scan: &ScanSource,
    predicate: &Predicate,
    cancel: &CancellationToken,
) -> Result<Vec<u32>, &'static str> {
    let kind = scan.columns().get(predicate.column).map(filter_value_kind);
    let matches = prepare_filter(scan.columns().len(), kind, predicate)?;
    let mut kept = Vec::new();
    let mut tally = bookie_results::result_predicate::CellTally::default();
    let mut index = 0_u64;
    scan_pages(scan, cancel, &ScanProgress::default(), |_, page| {
        for cells in page.rows.iter() {
            if cancel.is_cancelled() {
                return Err(bookie_results::result_scan::ScanError::Cancelled);
            }
            if matches(cells, &mut tally) {
                if kept.len() == bookie_core::MAX_QUERY_RESULT_BYTES / size_of::<u32>() {
                    return Err(bookie_results::result_scan::ScanError::TooManyRows);
                }
                kept.push(u32::try_from(index).map_err(|_| bookie_results::result_scan::ScanError::TooManyRows)?);
            }
            index = index.saturating_add(1);
        }
        Ok(std::ops::ControlFlow::Continue(()))
    })
    .map_err(|error| match error {
        bookie_results::result_scan::ScanError::Cancelled => "canceled the filter",
        bookie_results::result_scan::ScanError::PageBudget => {
            "not enough memory to scan this result; close other large results and retry"
        }
        bookie_results::result_scan::ScanError::TooManyRows => "the filter found too many rows",
        _ => "the scan did not finish",
    })?;
    Ok(kept)
}

fn compare_message(error: CompareError) -> &'static str {
    match error {
        CompareError::Cancelled => "canceled the comparison",
        CompareError::PageMemoryBusy => "not enough memory to compare this result; close other large results and retry",
        _ => "the comparison did not finish",
    }
}

fn diff_view(report: &CompareReport, keyed: bool) -> Diff {
    let summary = &report.summary;
    let rows = &report.diff.rows;
    let shown = rows.len().min(MAX_DIFF_ROWS);
    let diff_rows = (0..shown)
        .filter_map(|index| rows.get(index))
        .map(|row| DiffRow {
            change: match row.first() {
                Some(Value::Text(label)) if label == "Added" => "Added",
                Some(Value::Text(label)) if label == "Removed" => "Removed",
                Some(Value::Text(label)) if label == "Before" => "Before",
                _ => "After",
            },
            cells: row.iter().skip(1).cloned().collect(),
        })
        .collect();
    Diff {
        summary: DiffSummary {
            keyed,
            equal: summary.equal,
            added: summary.added,
            removed: summary.removed,
            changed: summary.changed,
            unknown: summary.unknown_left + summary.unknown_right,
        },
        rows: diff_rows,
        capped: rows.len() > MAX_DIFF_ROWS,
    }
}

fn find_message(error: FindError) -> &'static str {
    match error {
        FindError::Predicate(_) => "invalid search text",
        FindError::Scan(bookie_results::result_scan::ScanError::Cancelled) => "canceled the search",
        FindError::Scan(bookie_results::result_scan::ScanError::PageBudget) => {
            "not enough memory to search this result; close other large results and retry"
        }
        FindError::Scan(_) => "the scan did not finish",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_synthetic_source_answers_through_the_results_crate() {
        let source: Source = Arc::new(Synthetic::new(1_000));
        assert_eq!(source.total(), 1_000);
        assert_eq!(source.row(7), row_at(7));
        assert_eq!(
            source
                .find("sample 999", 10, &CancellationToken::new())
                .map(|found| found.matches),
            Ok(vec![999])
        );
        assert!(!source.compare(false, &CancellationToken::new()).unwrap().summary.keyed);
    }

    #[test]
    fn bounded_visit_does_not_clone_a_non_lending_source() {
        struct NonLending(Synthetic);
        impl ResultSource for NonLending {
            fn columns(&self) -> &[ColumnMeta] {
                self.0.columns()
            }
            fn total(&self) -> u64 {
                self.0.total()
            }
            fn row(&self, _: u64) -> Vec<Cell> {
                panic!("must not allocate a row")
            }
            fn find(&self, q: &str, cap: usize, cancel: &CancellationToken) -> Result<FindResult, &'static str> {
                self.0.find(q, cap, cancel)
            }
            fn filter(&self, p: &Predicate, cancel: &CancellationToken) -> Result<Vec<u32>, &'static str> {
                self.0.filter(p, cancel)
            }
            fn compare(&self, keyed: bool, cancel: &CancellationToken) -> Result<Diff, &'static str> {
                self.0.compare(keyed, cancel)
            }
        }
        let source = NonLending(Synthetic::new(1));
        assert!(!source.visit_row_bounded(0, &mut |_| panic!("must not visit")));
    }

    #[test]
    fn synthetic_bounded_visit_produces_the_same_row_and_checks_bounds() {
        let source = Synthetic::new(1);
        let mut row = None;
        assert!(source.visit_row_bounded(0, &mut |cells| row = Some(cells.to_vec())));
        assert_eq!(row, Some(row_at(0)));
        assert!(!source.visit_row_bounded(1, &mut |_| panic!("out of bounds")));
    }

    #[test]
    fn every_result_spools_into_one_budget_for_the_whole_process() {
        let first = Synthetic::new(500).scan(&CancellationToken::new()).unwrap();
        let second = Synthetic::new(700).scan(&CancellationToken::new()).unwrap();
        let reserved = spool_manager().reserved_bytes();
        assert!(
            reserved >= first.spool().stored_bytes() + second.spool().stored_bytes() && reserved > 0,
            "two live results must count against one shared budget, saw {reserved}"
        );
    }

    #[test]
    fn equality_is_exact_and_typed_where_the_type_is_known() {
        let columns = crate::model::synthetic_columns();
        let exact = crate::model::parse_predicate("label = Sample 1", &columns).unwrap();
        let folded = crate::model::parse_predicate("label = sample 1", &columns).unwrap();
        let source = Synthetic::new(10);
        assert_eq!(source.filter(&exact, &CancellationToken::new()), Ok(vec![1]));
        assert_eq!(source.filter(&folded, &CancellationToken::new()), Ok(vec![]));
        let bad = crate::model::parse_predicate("value = many", &columns).unwrap();
        assert_eq!(source.filter(&bad, &CancellationToken::new()), Ok(vec![]));
    }

    #[test]
    fn scans_locate_rows_across_short_and_empty_pages() {
        let spool = spool_manager().create().unwrap();
        let columns = column_infos();
        for (index, rows) in [vec![row_at(0), row_at(1)], vec![], vec![row_at(2)]]
            .into_iter()
            .enumerate()
        {
            let page = QueryResult {
                columns: columns.clone(),
                rows: QueryRows::from_rows(rows),
                truncated: false,
            };
            block_on(spool.append_page(index as u64, Arc::new(page))).unwrap();
        }
        let scan = ScanSource::new(spool, columns, 3);
        let cancel = CancellationToken::new();
        let found = find_in(&scan, "sample 2", 10, &cancel).unwrap();
        assert_eq!(found.matches, [2]);
        assert_eq!(found.scanned, 3);
        let capped = find_in(&scan, "sample", 2, &cancel).unwrap();
        assert_eq!(capped.matches, [0, 1]);
        assert!(capped.capped);
        assert_eq!(capped.scanned, 3);
        let predicate = crate::model::parse_predicate("label = Sample 2", &synthetic_columns()).unwrap();
        assert_eq!(filter_in(&scan, &predicate, &cancel), Ok(vec![2]));
    }

    #[test]
    fn a_shared_scan_budget_refusal_is_actionable_for_each_consumer() {
        let scan_error = bookie_results::result_scan::ScanError::PageBudget;
        assert!(find_message(FindError::Scan(scan_error)).contains("memory"));
        assert!(compare_message(CompareError::PageMemoryBusy).contains("memory"));
    }
}
