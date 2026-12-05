#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::{CATALOG_OBJECT_LIMIT, ConnectOptions, DatabaseDriver, OperationControl};
use drivers_sqlite::SqliteDriver;
use sqlx::Connection;
use std::time::Duration;
use tempfile::TempDir;

#[tokio::test]
async fn table_catalog_reports_the_actual_limit_and_preserves_the_sorted_prefix() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("catalog.db");
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let mut setup = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let mut sql = String::from("BEGIN;");
    for index in (0..CATALOG_OBJECT_LIMIT).rev() {
        sql.push_str(&format!("CREATE TABLE item_{index:05} (id INTEGER);"));
    }
    sql.push_str("COMMIT;");
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&mut setup)
        .await
        .unwrap();

    let connection = SqliteDriver
        .connect(ConnectOptions {
            database: path.to_string_lossy().into_owned(),
            ..Default::default()
        })
        .await
        .unwrap();
    let control = OperationControl::with_timeout(Duration::from_secs(60));
    let exact = connection.list_tables_bounded_controlled(&control).await.unwrap();
    assert_eq!(exact.items.len(), CATALOG_OBJECT_LIMIT);
    assert!(!exact.truncated);
    assert_eq!(exact.items.first().unwrap().name, "item_00000");
    assert_eq!(
        exact.items.last().unwrap().name,
        format!("item_{:05}", CATALOG_OBJECT_LIMIT - 1)
    );

    sqlx::query("CREATE TABLE item_99999 (id INTEGER)")
        .execute(&mut setup)
        .await
        .unwrap();
    let over = connection.list_tables_bounded_controlled(&control).await.unwrap();
    assert_eq!(over.items.len(), CATALOG_OBJECT_LIMIT);
    assert!(over.truncated);
    assert_eq!(over.items, exact.items);
}
