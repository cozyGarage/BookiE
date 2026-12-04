#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use bookie_core::sql_literal::render_sql_literal;
use bookie_core::{ConnectOptions, DatabaseDriver, Value};
use drivers_sqlite::SqliteDriver;
use tempfile::TempDir;

#[tokio::test]
async fn sql_file_export_replays_text_containing_nul_without_losing_bytes() {
    use bookie_core::export::{CsvOptions, ResultExport, ResultFormat, SqlTarget, write_result_file};

    let directory = TempDir::new().unwrap();
    let connection = SqliteDriver.connect(ConnectOptions::default()).await.unwrap();
    connection.execute("CREATE TABLE source (value TEXT)").await.unwrap();
    connection.execute("CREATE TABLE target (value TEXT)").await.unwrap();
    connection
        .execute("INSERT INTO source VALUES (CAST(X'610062' AS TEXT))")
        .await
        .unwrap();
    let result = connection.query("SELECT value FROM source").await.unwrap();
    assert_eq!(result.rows, vec![vec![Value::Text("a\0b".into())]]);

    let path = directory.path().join("export.sql");
    let options = CsvOptions::default();
    let export = ResultExport {
        format: ResultFormat::Sql,
        csv: &options,
        sql: Some(SqlTarget {
            driver_id: "sqlite",
            schema: None,
            table: "target",
        }),
    };
    write_result_file(&path, &result, &export, || false, |_| {}).unwrap();
    let sql = std::fs::read_to_string(path).unwrap();
    connection.execute(&sql).await.unwrap();
    let replayed = connection
        .query("SELECT hex(CAST(value AS BLOB)) FROM target")
        .await
        .unwrap();
    assert_eq!(replayed.rows, vec![vec![Value::Text("610062".into())]]);
}

#[tokio::test]
async fn a_text_value_with_a_nul_byte_survives_a_generated_sqlite_literal() {
    let directory = TempDir::new().unwrap();
    std::fs::File::create(directory.path().join("nul.db")).unwrap();
    let connection = SqliteDriver
        .connect(ConnectOptions {
            database: directory.path().join("nul.db").to_string_lossy().to_string(),
            ..Default::default()
        })
        .await
        .unwrap();
    let literal = render_sql_literal("sqlite", &Value::Text("a\0b".into())).unwrap();

    let result = connection
        .query(&format!("SELECT {literal}, length(CAST({literal} AS BLOB))"))
        .await
        .unwrap();

    assert_eq!(result.rows, vec![vec![Value::Text("a\0b".into()), Value::Int(3)]]);
}
