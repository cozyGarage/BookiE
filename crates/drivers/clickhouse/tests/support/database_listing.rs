#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{connect, start_clickhouse};
use bookie_core::OperationControl;

#[tokio::test]
#[ignore = "requires docker"]
async fn list_databases_returns_user_databases_and_hides_system_ones() {
    let (_c, opts) = start_clickhouse().await;
    let conn = connect(opts).await;
    conn.execute("CREATE DATABASE alpha_db").await.unwrap();

    let names = conn.list_databases().await.unwrap();

    assert!(names.contains(&"alpha_db".to_string()), "{names:?}");
    assert!(!names.contains(&"system".to_string()), "{names:?}");
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(10));
    let bounded = conn.list_databases_bounded_controlled(&control).await.unwrap();
    assert!(!bounded.truncated);
    assert_eq!(bounded.items, names);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_view_definition_is_its_create_statement_and_a_table_has_none() {
    let (_c, opts) = start_clickhouse().await;
    let conn = connect(opts).await;
    for sql in [
        "CREATE TABLE base (id UInt32) ENGINE = MergeTree ORDER BY id",
        "CREATE VIEW recent AS SELECT id FROM base WHERE id > 41",
        "CREATE MATERIALIZED VIEW totals ENGINE = MergeTree ORDER BY id AS SELECT id FROM base",
    ] {
        conn.execute(sql).await.unwrap();
    }

    let view = conn.view_definition(None, "recent").await.unwrap().expect("a view");
    assert!(view.starts_with("CREATE VIEW") && view.contains("41"), "{view}");
    let materialized = conn
        .view_definition(None, "totals")
        .await
        .unwrap()
        .expect("a materialized view");
    assert!(materialized.contains("MATERIALIZED VIEW"), "{materialized}");
    assert_eq!(conn.view_definition(None, "base").await.unwrap(), None);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn table_and_existing_column_comments_are_changed_with_alter() {
    use bookie_core::sql_ddl::{DraftColumn, build_alter_column, build_table_comment};
    let (_c, opts) = start_clickhouse().await;
    let conn = connect(opts).await;
    conn.execute("CREATE TABLE commented (id UInt32, label String COMMENT 'old') ENGINE = MergeTree ORDER BY id")
        .await
        .unwrap();

    conn.execute(&build_table_comment("clickhouse", None, "commented", Some("it's the orders")).unwrap())
        .await
        .unwrap();
    let stored = conn
        .query("SELECT comment FROM system.tables WHERE database = currentDatabase() AND name = 'commented'")
        .await
        .unwrap();
    assert_eq!(
        stored.rows.iter().next().unwrap()[0],
        bookie_core::Value::Text("it's the orders".into())
    );
    conn.execute(&build_table_comment("clickhouse", None, "commented", None).unwrap())
        .await
        .unwrap();
    let cleared_table = conn
        .query("SELECT comment FROM system.tables WHERE database = currentDatabase() AND name = 'commented'")
        .await
        .unwrap();
    assert_eq!(
        cleared_table.rows.iter().next().unwrap()[0],
        bookie_core::Value::Text(String::new())
    );

    let label = |columns: Vec<bookie_core::ColumnInfo>| columns.into_iter().find(|c| c.name == "label").unwrap();
    let mut draft = DraftColumn::from_info(label(conn.fetch_columns(None, "commented").await.unwrap()));
    assert_eq!(draft.comment.as_deref(), Some("old"));
    draft.comment = Some("shown to customers".into());
    for statement in build_alter_column("clickhouse", None, "commented", &draft).unwrap() {
        conn.execute(&statement).await.unwrap();
    }
    let updated = label(conn.fetch_columns(None, "commented").await.unwrap());
    assert_eq!(updated.comment.as_deref(), Some("shown to customers"));

    let mut cleared = DraftColumn::from_info(updated);
    cleared.comment = None;
    for statement in build_alter_column("clickhouse", None, "commented", &cleared).unwrap() {
        conn.execute(&statement).await.unwrap();
    }
    assert_eq!(
        label(conn.fetch_columns(None, "commented").await.unwrap()).comment,
        None
    );
}
