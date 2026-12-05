use bookie_core::{ConnectOptions, DatabaseDriver};
use drivers_duckdb::DuckdbDriver;

#[tokio::test]
async fn a_view_is_listed_as_a_view_and_not_as_a_table() {
    let connection = DuckdbDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    connection
        .execute("CREATE TABLE t (id INTEGER PRIMARY KEY, name VARCHAR)")
        .await
        .unwrap();
    connection.execute("CREATE VIEW v AS SELECT * FROM t").await.unwrap();

    let tables: Vec<_> = connection
        .list_tables()
        .await
        .unwrap()
        .into_iter()
        .map(|info| info.name)
        .collect();
    let views: Vec<_> = connection
        .list_views()
        .await
        .unwrap()
        .into_iter()
        .map(|info| info.name)
        .collect();
    let columns = connection.fetch_columns(Some("main"), "v").await.unwrap();

    assert_eq!(tables, ["t"]);
    assert_eq!(views, ["v"]);
    let control = bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let bounded_tables = connection.list_tables_bounded_controlled(&control).await.unwrap();
    let bounded_views = connection
        .list_views_excluding_bounded_controlled(&[], &control)
        .await
        .unwrap();
    assert!(!bounded_tables.truncated);
    assert!(!bounded_views.truncated);
    assert_eq!(bounded_tables.items.len(), 1);
    assert_eq!(bounded_tables.items[0].name, "t");
    assert_eq!(bounded_views.items.len(), 1);
    assert_eq!(bounded_views.items[0].name, "v");
    assert_eq!(
        columns.iter().map(|column| column.name.as_str()).collect::<Vec<_>>(),
        ["id", "name"]
    );
}

#[tokio::test]
async fn a_view_definition_is_its_create_statement_and_a_table_has_none() {
    let connection = DuckdbDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    for sql in [
        "CREATE TABLE t (id INTEGER PRIMARY KEY, name VARCHAR)",
        "CREATE VIEW \"odd view\" AS SELECT id FROM t WHERE id > 41",
        "CREATE TEMP VIEW shadowed AS SELECT 2 AS temp_marker",
    ] {
        connection.execute(sql).await.unwrap();
    }

    let definition = connection
        .view_definition(Some("main"), "odd view")
        .await
        .unwrap()
        .expect("the view has a definition");
    assert!(
        definition.starts_with("CREATE VIEW") && definition.contains("41"),
        "{definition}"
    );
    let temp = connection.view_definition(None, "shadowed").await.unwrap();
    assert!(temp.is_some_and(|text| text.contains("temp_marker")));
    assert_eq!(connection.view_definition(Some("main"), "t").await.unwrap(), None);
    assert_eq!(connection.view_definition(Some("main"), "missing").await.unwrap(), None);
}
