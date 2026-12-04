use bookie_core::Value;

use super::clickhouse::{connect, start_clickhouse};

#[tokio::test]
#[ignore = "requires docker"]
async fn text_with_substitute_character_survives_insert_export() {
    let (_container, options) = start_clickhouse().await;
    let connection = connect(options).await;
    connection
        .execute("CREATE TABLE control_text (value String) ENGINE = Memory")
        .await
        .unwrap();
    connection
        .execute("INSERT INTO control_text VALUES (unhex('611a62'))")
        .await
        .unwrap();
    let result = connection.query("SELECT value FROM control_text").await.unwrap();
    assert_eq!(result.rows, vec![vec![Value::Text("a\u{1a}b".into())]]);
    let columns = connection.fetch_columns(None, "control_text").await.unwrap();
    let insert =
        bookie_core::sql_literal::build_insert_literal("clickhouse", None, "control_text", &columns, &result.rows[0])
            .unwrap();
    connection.execute(&insert).await.unwrap();
    let replayed = connection
        .query("SELECT lower(hex(value)) FROM control_text")
        .await
        .unwrap();
    assert_eq!(replayed.rows, vec![vec![Value::Text("611a62".into())]; 2]);
}
