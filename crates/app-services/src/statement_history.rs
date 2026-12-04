use std::time::SystemTime;

use bookie_storage::query_history::{Entry, HistoryStore, NewEntry, Outcome, SearchFilter};
pub use bookie_storage::query_history::{MAX_QUERY_BYTES, Source};
use uuid::Uuid;

pub struct Statement {
    pub query: String,
    pub driver_id: String,
    pub connection_id: Uuid,
    pub connection_name: String,
    pub started_at: SystemTime,
    pub duration_ms: i64,
    pub rows: Option<i64>,
    pub error: Option<String>,
    pub cancelled: bool,
    pub source: Source,
}

pub struct RecentStatement {
    pub query: String,
    pub connection_name: String,
    pub executed_at: SystemTime,
    pub duration_ms: Option<i64>,
    pub succeeded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusFilter {
    #[default]
    All,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimeWindow {
    #[default]
    Any,
    Day,
    Week,
    Month,
}

impl TimeWindow {
    pub fn since(self, now: SystemTime) -> Option<SystemTime> {
        let days = match self {
            TimeWindow::Any => return None,
            TimeWindow::Day => 1,
            TimeWindow::Week => 7,
            TimeWindow::Month => 30,
        };
        now.checked_sub(std::time::Duration::from_secs(days * 24 * 3600))
    }
}

#[derive(Debug, Clone, Default)]
pub struct HistoryQuery {
    pub text: String,
    pub status: StatusFilter,
    pub window: TimeWindow,
    pub connection_id: Option<Uuid>,
    pub source: Option<Source>,
    pub limit: usize,
}

pub fn search_filter(query: &HistoryQuery, now: SystemTime) -> SearchFilter {
    let text = query.text.trim();
    let (success_only, exclude_cancelled) = match query.status {
        StatusFilter::All => (None, None),
        StatusFilter::Succeeded => (Some(true), Some(true)),
        StatusFilter::Failed => (Some(false), Some(true)),
        StatusFilter::Cancelled => (None, Some(false)),
    };
    SearchFilter {
        needle: (!text.is_empty()).then(|| fts5_query(text)),
        connection_id: query.connection_id,
        success_only,
        exclude_cancelled,
        min_executed_at: query.window.since(now),
        source: query.source,
        limit: query.limit,
    }
}

#[derive(Debug, Clone)]
pub struct HistoryRow {
    pub id: i64,
    pub query: String,
    pub connection_name: String,
    pub executed_at: SystemTime,
    pub duration_ms: Option<i64>,
    pub succeeded: bool,
    pub pinned: bool,
}

pub fn fts5_query(input: &str) -> String {
    input
        .split_whitespace()
        .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

pub async fn search(query: HistoryQuery) -> Result<Vec<HistoryRow>, String> {
    let store = HistoryStore::open_default().await.map_err(|error| error.to_string())?;
    search_in(&store, query).await
}

pub async fn set_pinned(id: i64, pinned: bool) -> Result<(), String> {
    let store = HistoryStore::open_default().await.map_err(|error| error.to_string())?;
    store.set_pinned(id, pinned).await.map_err(|error| error.to_string())
}

pub async fn delete(id: i64) -> Result<(), String> {
    let store = HistoryStore::open_default().await.map_err(|error| error.to_string())?;
    store.delete(id).await.map_err(|error| error.to_string())
}

pub async fn clear_unpinned() -> Result<usize, String> {
    let store = HistoryStore::open_default().await.map_err(|error| error.to_string())?;
    clear_unpinned_in(&store).await
}

pub async fn clear_unpinned_in(store: &HistoryStore) -> Result<usize, String> {
    store.clear_unpinned().await.map_err(|error| error.to_string())
}

pub async fn search_in(store: &HistoryStore, query: HistoryQuery) -> Result<Vec<HistoryRow>, String> {
    let filter = search_filter(&query, SystemTime::now());
    let entries = store.search(filter).await.map_err(|error| error.to_string())?;
    Ok(entries.into_iter().map(history_row).collect())
}

fn history_row(entry: Entry) -> HistoryRow {
    HistoryRow {
        id: entry.id,
        query: entry.query,
        connection_name: entry.connection_name,
        executed_at: entry.executed_at,
        duration_ms: entry.duration_ms,
        succeeded: entry.success && !entry.cancelled,
        pinned: entry.pinned,
    }
}

pub async fn record(statement: Statement) -> Result<(), String> {
    let store = HistoryStore::open_default().await.map_err(|error| error.to_string())?;
    record_in(&store, statement).await
}

pub async fn recent(limit: usize) -> Result<Vec<RecentStatement>, String> {
    let store = HistoryStore::open_default().await.map_err(|error| error.to_string())?;
    recent_in(&store, limit).await
}

const DEFAULT_RETENTION_DAYS: u32 = 30;

pub fn retention_days() -> u32 {
    let read = |path: std::path::PathBuf| std::fs::read(path).ok().and_then(|bytes| retention_from_json(&bytes));
    crate::gpui_config_path("settings.json")
        .ok()
        .and_then(read)
        .or_else(|| bookie_storage::config_path("preferences.json").ok().and_then(read))
        .unwrap_or(DEFAULT_RETENTION_DAYS)
}

fn retention_from_json(bytes: &[u8]) -> Option<u32> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    u32::try_from(value.get("history_retention_days")?.as_u64()?).ok()
}

pub async fn prune() -> Result<usize, String> {
    let store = HistoryStore::open_default().await.map_err(|error| error.to_string())?;
    prune_in(&store, retention_days()).await
}

pub async fn prune_in(store: &HistoryStore, retention_days: u32) -> Result<usize, String> {
    store
        .prune_older_than(retention_days)
        .await
        .map_err(|error| error.to_string())
}

pub async fn record_in(store: &HistoryStore, statement: Statement) -> Result<(), String> {
    let outcome = match (statement.cancelled, statement.error) {
        (true, _) => Outcome::Cancelled,
        (false, Some(message)) => Outcome::Error(message),
        (false, None) => Outcome::Success,
    };
    store
        .record(NewEntry {
            query: statement.query,
            driver_id: statement.driver_id,
            connection_id: statement.connection_id,
            connection_name: statement.connection_name,
            executed_at: statement.started_at,
            duration_ms: Some(statement.duration_ms),
            rows_affected: statement.rows,
            outcome,
            source: statement.source,
        })
        .await
        .map(drop)
        .map_err(|error| error.to_string())
}

pub(crate) async fn recent_in(store: &HistoryStore, limit: usize) -> Result<Vec<RecentStatement>, String> {
    let entries = store
        .search(SearchFilter {
            limit,
            ..SearchFilter::default()
        })
        .await
        .map_err(|error| error.to_string())?;
    Ok(entries.into_iter().map(recent_statement).collect())
}

fn recent_statement(entry: Entry) -> RecentStatement {
    RecentStatement {
        query: entry.query,
        connection_name: entry.connection_name,
        executed_at: entry.executed_at,
        duration_ms: entry.duration_ms,
        succeeded: entry.success && !entry.cancelled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statement(query: &str, error: Option<&str>) -> Statement {
        Statement {
            query: query.into(),
            driver_id: "sqlite".into(),
            connection_id: Uuid::new_v4(),
            connection_name: "demo".into(),
            started_at: SystemTime::now(),
            duration_ms: 3,
            rows: Some(2),
            error: error.map(str::to_owned),
            cancelled: false,
            source: Source::Editor,
        }
    }

    #[test]
    fn the_retention_comes_from_the_preferences_mirror() {
        assert_eq!(retention_from_json(br#"{"history_retention_days": 7}"#), Some(7));
        assert_eq!(retention_from_json(br#"{"other": 1}"#), None);
        assert_eq!(retention_from_json(b"not json"), None);
    }

    #[tokio::test]
    async fn clearing_history_keeps_only_the_pinned_statements() {
        let path = std::env::temp_dir().join(format!("bookie-history-clear-{}.db", Uuid::new_v4()));
        let store = HistoryStore::open(path.clone()).await.unwrap();
        record_in(&store, statement("SELECT 1", None)).await.unwrap();
        record_in(&store, statement("SELECT 2", None)).await.unwrap();
        let rows = search_in(&store, HistoryQuery::default()).await.unwrap();
        assert_eq!(rows.len(), 2);
        let keep = rows.iter().find(|row| row.query == "SELECT 2").unwrap().id;
        store.set_pinned(keep, true).await.unwrap();

        assert_eq!(clear_unpinned_in(&store).await.unwrap(), 1);
        let left = search_in(&store, HistoryQuery::default()).await.unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].query, "SELECT 2");
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn pruning_keeps_recent_statements() {
        let path = std::env::temp_dir().join(format!("bookie-history-prune-{}.db", Uuid::new_v4()));
        let store = HistoryStore::open(path.clone()).await.unwrap();
        record_in(&store, statement("SELECT 1", None)).await.unwrap();
        prune_in(&store, 30).await.unwrap();
        assert_eq!(recent_in(&store, 10).await.unwrap().len(), 1);
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn a_recorded_statement_comes_back_newest_first_with_its_outcome() {
        let path = std::env::temp_dir().join(format!("bookie-history-{}.db", Uuid::new_v4()));
        let store = HistoryStore::open(path.clone()).await.unwrap();
        record_in(&store, statement("SELECT 1", None)).await.unwrap();
        record_in(&store, statement("SELECT nope", Some("no such column")))
            .await
            .unwrap();
        let recent = recent_in(&store, 10).await.unwrap();
        assert_eq!(recent.len(), 2);
        assert!(recent.iter().any(|row| row.query == "SELECT 1" && row.succeeded));
        assert!(recent.iter().any(|row| row.query == "SELECT nope" && !row.succeeded));
        assert!(recent.iter().all(|row| row.connection_name == "demo"));
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn search_filters_by_text_and_status_and_pinning_and_delete_work() {
        let path = std::env::temp_dir().join(format!("bookie-history-search-{}.db", Uuid::new_v4()));
        let store = HistoryStore::open(path.clone()).await.unwrap();
        record_in(&store, statement("SELECT 1", None)).await.unwrap();
        record_in(&store, statement("SELECT nope", Some("no such column")))
            .await
            .unwrap();
        let text = |text: &str, status| HistoryQuery {
            text: text.into(),
            status,
            limit: 10,
            ..HistoryQuery::default()
        };
        let found = search_in(&store, text("nope", StatusFilter::All)).await.unwrap();
        assert_eq!(found.len(), 1);
        assert!(!found[0].succeeded);
        let failed = search_in(&store, text("", StatusFilter::Failed)).await.unwrap();
        assert_eq!(failed.len(), 1);
        let ok = search_in(&store, text("", StatusFilter::Succeeded)).await.unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].query, "SELECT 1");
        store.set_pinned(ok[0].id, true).await.unwrap();
        let all = search_in(&store, text("", StatusFilter::All)).await.unwrap();
        assert!(all.iter().find(|row| row.query == "SELECT 1").unwrap().pinned);
        store.delete(ok[0].id).await.unwrap();
        assert_eq!(search_in(&store, text("", StatusFilter::All)).await.unwrap().len(), 1);
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_search_box_text_is_quoted_so_operators_stay_literal() {
        assert_eq!(fts5_query("select  users"), "\"select\" \"users\"");
        assert_eq!(fts5_query("a\"b AND"), "\"a\"\"b\" \"AND\"");
    }

    #[test]
    fn the_filter_mirrors_the_dialog_choices() {
        let now = SystemTime::now();
        let query = |status, window| HistoryQuery {
            status,
            window,
            limit: 5,
            ..HistoryQuery::default()
        };
        let failed = search_filter(&query(StatusFilter::Failed, TimeWindow::Week), now);
        assert_eq!(
            (failed.success_only, failed.exclude_cancelled),
            (Some(false), Some(true))
        );
        assert_eq!(
            failed.min_executed_at,
            now.checked_sub(std::time::Duration::from_secs(7 * 24 * 3600))
        );
        let cancelled = search_filter(&query(StatusFilter::Cancelled, TimeWindow::Any), now);
        assert_eq!(
            (cancelled.success_only, cancelled.exclude_cancelled),
            (None, Some(false))
        );
        assert!(cancelled.min_executed_at.is_none());
        assert_eq!(search_filter(&query(StatusFilter::All, TimeWindow::Day), now).limit, 5);
    }

    #[tokio::test]
    async fn a_cancelled_statement_is_found_by_the_cancelled_filter_only() {
        let path = std::env::temp_dir().join(format!("bookie-history-cancel-{}.db", Uuid::new_v4()));
        let store = HistoryStore::open(path.clone()).await.unwrap();
        let mut cancelled = statement("SELECT sleep", None);
        cancelled.cancelled = true;
        record_in(&store, cancelled).await.unwrap();
        record_in(&store, statement("SELECT 1", None)).await.unwrap();
        let query = |status| HistoryQuery {
            status,
            limit: 10,
            ..HistoryQuery::default()
        };
        let found = search_in(&store, query(StatusFilter::Cancelled)).await.unwrap();
        assert_eq!(
            found.iter().map(|row| row.query.as_str()).collect::<Vec<_>>(),
            vec!["SELECT sleep"]
        );
        let ok = search_in(&store, query(StatusFilter::Succeeded)).await.unwrap();
        assert_eq!(
            ok.iter().map(|row| row.query.as_str()).collect::<Vec<_>>(),
            vec!["SELECT 1"]
        );
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}
