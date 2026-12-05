#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{connect, start_pg};

#[tokio::test]
#[ignore = "requires docker"]
async fn views_and_materialized_views_return_their_definition_and_tables_do_not() {
    let (_c, opts) = start_pg().await;
    let conn = connect(opts).await;
    for statement in [
        "CREATE SCHEMA \"odd schema\"",
        "CREATE TABLE \"odd schema\".items (id integer PRIMARY KEY, price numeric)",
        "CREATE VIEW \"odd schema\".pricey AS SELECT id FROM \"odd schema\".items WHERE price > 10",
        "CREATE MATERIALIZED VIEW \"odd schema\".item_count AS SELECT count(*) AS n FROM \"odd schema\".items",
    ] {
        conn.execute(statement).await.unwrap();
    }
    let view = conn
        .view_definition(Some("odd schema"), "pricey")
        .await
        .unwrap()
        .expect("a view");
    assert!(view.starts_with("CREATE VIEW \"odd schema\".pricey AS"), "{view}");
    assert!(view.contains("price > 10"), "{view}");
    let materialized = conn
        .view_definition(Some("odd schema"), "item_count")
        .await
        .unwrap()
        .expect("a materialized view");
    assert!(
        materialized.starts_with("CREATE MATERIALIZED VIEW \"odd schema\".item_count AS"),
        "{materialized}"
    );
    assert_eq!(conn.view_definition(Some("odd schema"), "items").await.unwrap(), None);
    assert_eq!(conn.view_definition(Some("odd schema"), "missing").await.unwrap(), None);
}
