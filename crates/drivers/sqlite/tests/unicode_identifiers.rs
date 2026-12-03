#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use bookie_core::{ConnectOptions, DatabaseDriver};
use drivers_sqlite::SqliteDriver;
use tempfile::TempDir;

const NFC: &str = "caf\u{e9}";
const NFD: &str = "cafe\u{301}";

#[tokio::test]
async fn names_that_differ_only_by_normalization_stay_separate_tables() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("unicode.db");
    std::fs::File::create(&path).unwrap();
    let conn = SqliteDriver
        .connect(ConnectOptions {
            database: path.to_string_lossy().to_string(),
            ..Default::default()
        })
        .await
        .unwrap();
    for (name, label) in [(NFC, "composed"), (NFD, "decomposed")] {
        conn.execute(&format!(
            "CREATE TABLE \"{name}\" (id INTEGER PRIMARY KEY, \"{name}\" TEXT)"
        ))
        .await
        .unwrap();
        conn.execute(&format!("INSERT INTO \"{name}\" VALUES (1, '{label}')"))
            .await
            .unwrap();
    }

    let mut listed: Vec<String> = conn.list_tables().await.unwrap().into_iter().map(|t| t.name).collect();
    listed.sort();
    assert_eq!(
        listed,
        vec![NFD.to_string(), NFC.to_string()],
        "both names, exact code points"
    );

    for (name, label) in [(NFC, "composed"), (NFD, "decomposed")] {
        let columns = conn.fetch_columns(None, name).await.unwrap();
        assert_eq!(
            columns.iter().map(|column| column.name.as_str()).collect::<Vec<_>>(),
            ["id", name],
            "{name:?} keeps its own column name"
        );
        let rows = conn.fetch_rows(None, name, 0, 10).await.unwrap();
        assert_eq!(rows.rows.len(), 1);
        assert_eq!(
            rows.rows[0][1],
            bookie_core::Value::Text(label.into()),
            "{name:?} reads its own row"
        );
    }
}
