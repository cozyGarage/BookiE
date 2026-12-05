use super::*;
use bookie_core::{ConnectOptions, DatabaseDriver, Value};

async fn table_with(rows: u64) -> (tempfile::TempDir, Arc<dyn Connection>) {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("pages.db");
    std::fs::File::create(&database).unwrap();
    let connection = drivers_sqlite::SqliteDriver
        .connect(ConnectOptions {
            database: database.to_string_lossy().into_owned(),
            ..Default::default()
        })
        .await
        .unwrap();
    let control = operation_control::bounded(30);
    connection
        .execute_controlled("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT)", &control)
        .await
        .unwrap();
    connection
        .execute_controlled(
            &format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows}) \
                 INSERT INTO t (id, name) SELECT i, 'row ' || i FROM n"
            ),
            &control,
        )
        .await
        .unwrap();
    (directory, Arc::from(connection))
}

fn plan() -> PagePlan {
    PagePlan {
        driver_id: "sqlite".into(),
        schema: None,
        table: "t".into(),
        columns: Vec::new(),
        filter: FilterSet::default(),
        sort: None,
        row_id_order: false,
        timeout_secs: 0,
    }
}

fn runner(runtime: &Arc<tokio::runtime::Runtime>) -> PageRunner {
    let runtime = runtime.clone();
    Arc::new(move |future| runtime.block_on(future))
}

fn runtime() -> Arc<tokio::runtime::Runtime> {
    Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap(),
    )
}

#[test]
fn pages_cover_the_table_once_in_key_order_and_stop() {
    let runtime = runtime();
    let total = EXPORT_PAGE_ROWS * 2 + 7;
    let (_directory, connection) = runtime.block_on(table_with(total));
    let mut next = page_fetcher(connection, plan(), runner(&runtime), CancellationToken::new());
    let mut seen = Vec::new();
    while let Some(rows) = next().unwrap() {
        seen.extend(rows.into_iter().map(|row| row[0].clone()));
    }
    let expected: Vec<Value> = (1..=total as i64).map(Value::Int).collect();
    assert_eq!(seen, expected);
    assert!(next().unwrap().is_none());
}

#[test]
fn an_exact_multiple_of_the_page_size_ends_on_an_empty_page() {
    let runtime = runtime();
    let (_directory, connection) = runtime.block_on(table_with(EXPORT_PAGE_ROWS));
    let mut next = page_fetcher(connection, plan(), runner(&runtime), CancellationToken::new());
    assert_eq!(next().unwrap().unwrap().len() as u64, EXPORT_PAGE_ROWS);
    assert!(next().unwrap().is_none());
}

#[test]
fn a_cancelled_page_fetch_reports_cancellation_instead_of_source_failure() {
    let runtime = runtime();
    let (_directory, connection) = runtime.block_on(table_with(1));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let mut next = page_fetcher(connection, plan(), runner(&runtime), cancel);

    assert!(matches!(next(), Err(ExportError::Cancelled)));
}

#[test]
fn a_missing_table_is_reported_to_the_exporter() {
    let runtime = runtime();
    let (_directory, connection) = runtime.block_on(table_with(1));
    let mut missing = plan();
    missing.table = "absent".into();
    let mut next = page_fetcher(connection, missing, runner(&runtime), CancellationToken::new());
    assert!(matches!(next(), Err(ExportError::Source(_))));
}

#[test]
fn a_filter_limits_the_exported_rows() {
    let runtime = runtime();
    let (_directory, connection) = runtime.block_on(table_with(30));
    let columns = runtime
        .block_on(connection.fetch_columns_controlled(None, "t", &operation_control::bounded(30)))
        .unwrap();
    let mut filtered = plan();
    filtered.filter = FilterSet {
        rules: vec![bookie_core::FilterRule {
            column: "id".into(),
            op: bookie_core::FilterOp::Gt,
            value: Some(bookie_core::FilterValue::Single("25".into())),
        }],
        ..FilterSet::default()
    };
    filtered.columns = columns;
    let mut next = page_fetcher(connection, filtered, runner(&runtime), CancellationToken::new());
    assert_eq!(next().unwrap().unwrap().len(), 5);
}

#[test]
fn a_table_larger_than_one_page_exports_to_a_complete_csv_file() {
    use bookie_core::export::{CsvOptions, ResultExport, ResultFormat, write_paged_file};
    let runtime = runtime();
    let total = EXPORT_PAGE_ROWS * 2 + 3;
    let (directory, connection) = runtime.block_on(table_with(total));
    let columns = runtime
        .block_on(connection.fetch_columns_controlled(None, "t", &operation_control::bounded(30)))
        .unwrap();
    let next = page_fetcher(connection, plan(), runner(&runtime), CancellationToken::new());
    let path = directory.path().join("all.csv");
    let options = CsvOptions::default();
    write_paged_file(
        &path,
        &columns,
        total as usize,
        &ResultExport {
            format: ResultFormat::Csv,
            csv: &options,
            sql: None,
        },
        next,
        || false,
        |_| {},
    )
    .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len() as u64, total + 1);
    assert_eq!(lines[0], "id,name");
    assert_eq!(lines[1], "1,row 1");
    assert_eq!(lines[total as usize], format!("{total},row {total}"));
}

struct ShortPages(Arc<dyn Connection>);

const SHORT_PAGE: usize = 1_000;

fn shortened(mut result: bookie_core::QueryResult) -> bookie_core::QueryResult {
    let mut rows = std::mem::take(&mut result.rows).into_rows();
    if rows.len() > SHORT_PAGE {
        rows.truncate(SHORT_PAGE);
        result.truncated = true;
    }
    result.rows = bookie_core::QueryRows::from_rows(rows);
    result
}

#[async_trait::async_trait]
impl Connection for ShortPages {
    async fn list_tables(&self) -> Result<Vec<bookie_core::TableInfo>, DriverError> {
        self.0.list_tables().await
    }

    async fn fetch_columns(&self, schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        self.0.fetch_columns(schema, table).await
    }

    async fn fetch_rows(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<bookie_core::QueryResult, DriverError> {
        self.0.fetch_rows(schema, table, offset, limit).await.map(shortened)
    }

    async fn query(&self, sql: &str) -> Result<bookie_core::QueryResult, DriverError> {
        self.0.query(sql).await.map(shortened)
    }

    async fn query_params(&self, sql: &str, params: &[Value]) -> Result<bookie_core::QueryResult, DriverError> {
        self.0.query_params(sql, params).await.map(shortened)
    }

    async fn execute(&self, sql: &str) -> Result<bookie_core::ExecResult, DriverError> {
        self.0.execute(sql).await
    }

    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<bookie_core::ExecResult, DriverError> {
        self.0.execute_params(sql, params).await
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        self.0.execute_in_transaction(statements).await
    }

    async fn ping(&self) -> Result<(), DriverError> {
        self.0.ping().await
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

#[test]
fn a_page_cut_short_by_its_budget_continues_from_the_next_row() {
    let runtime = runtime();
    let (_directory, connection) = runtime.block_on(table_with(12_000));
    let short: Arc<dyn Connection> = Arc::new(ShortPages(connection));
    let mut fetch = page_fetcher(short, plan(), runner(&runtime), CancellationToken::new());
    let mut ids = Vec::new();
    while let Some(page) = fetch().unwrap() {
        assert!(page.len() <= SHORT_PAGE);
        ids.extend(page.into_iter().map(|row| match row[0] {
            Value::Int(id) => id,
            ref other => panic!("unexpected id {other:?}"),
        }));
    }
    assert_eq!(ids, (1..=12_000).collect::<Vec<_>>());
}
