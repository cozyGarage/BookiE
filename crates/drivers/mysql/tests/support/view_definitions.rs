use super::{connect, start_mariadb, start_mysql};
use bookie_core::Connection;

#[tokio::test]
#[ignore = "requires docker"]
async fn mysql_views_return_their_definition_and_tables_do_not() {
    let (_container, opts) = start_mysql().await;
    assert_view_definitions(connect(opts).await.as_ref()).await;
}

#[tokio::test]
#[ignore = "requires docker"]
async fn mariadb_views_return_their_definition_and_tables_do_not() {
    let (_container, opts) = start_mariadb().await;
    assert_view_definitions(connect(opts).await.as_ref()).await;
}

async fn assert_view_definitions(conn: &dyn Connection) {
    for sql in [
        "CREATE TABLE ddl_items (id INT PRIMARY KEY, price DECIMAL(10,2))",
        "CREATE VIEW `pricey``items` AS SELECT id FROM ddl_items WHERE price > 10",
    ] {
        conn.execute(sql).await.unwrap();
    }
    let view = conn
        .view_definition(None, "pricey`items")
        .await
        .unwrap()
        .expect("a view");
    assert!(view.contains("CREATE") && view.contains("VIEW"), "{view}");
    assert!(view.contains("10"), "{view}");
    assert_eq!(conn.view_definition(None, "ddl_items").await.unwrap(), None);
    assert_eq!(conn.view_definition(None, "missing").await.unwrap(), None);
}
