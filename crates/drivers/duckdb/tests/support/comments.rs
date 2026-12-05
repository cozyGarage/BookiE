use bookie_core::sql_ddl::{DraftColumn, build_alter_column, build_table_comment};
use bookie_core::{ConnectOptions, DatabaseDriver};
use drivers_duckdb::DuckdbDriver;

#[tokio::test]
async fn table_and_column_comments_are_written_read_back_and_cleared() {
    let connection = DuckdbDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    connection
        .execute("CREATE TABLE orders (id INTEGER PRIMARY KEY, label VARCHAR)")
        .await
        .unwrap();

    let table_comment = build_table_comment("duckdb", Some("main"), "orders", Some("it's the orders")).unwrap();
    connection.execute(&table_comment).await.unwrap();
    let stored = connection
        .query("SELECT comment FROM duckdb_tables() WHERE table_name = 'orders'")
        .await
        .unwrap();
    assert_eq!(
        stored.rows.iter().next().unwrap()[0],
        bookie_core::Value::Text("it's the orders".into())
    );

    let columns = connection.fetch_columns(Some("main"), "orders").await.unwrap();
    let label = columns.iter().find(|column| column.name == "label").unwrap().clone();
    assert_eq!(label.comment, None);
    let mut draft = DraftColumn::from_info(label.clone());
    draft.comment = Some("shown to customers".into());
    for statement in build_alter_column("duckdb", Some("main"), "orders", &draft).unwrap() {
        connection.execute(&statement).await.unwrap();
    }
    let columns = connection.fetch_columns(Some("main"), "orders").await.unwrap();
    let label = columns.iter().find(|column| column.name == "label").unwrap().clone();
    assert_eq!(label.comment.as_deref(), Some("shown to customers"));

    let mut cleared = DraftColumn::from_info(label);
    cleared.comment = None;
    for statement in build_alter_column("duckdb", Some("main"), "orders", &cleared).unwrap() {
        connection.execute(&statement).await.unwrap();
    }
    let columns = connection.fetch_columns(None, "orders").await.unwrap();
    assert_eq!(
        columns.iter().find(|column| column.name == "label").unwrap().comment,
        None
    );
}
