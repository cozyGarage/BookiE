use super::*;

#[tokio::test]
#[ignore = "requires docker"]
async fn normalization_distinct_table_names_keep_their_own_rows() {
    let (_container, opts) = start_mysql().await;
    let connection = connect(opts).await;
    let names = ["caf\u{e9}", "cafe\u{301}"];
    for (index, name) in names.iter().enumerate() {
        let quoted = bookie_core::sql_dialect::quote_ident("mysql", name);
        connection
            .execute(&format!("CREATE TABLE {quoted} (value INT)"))
            .await
            .unwrap();
        connection
            .execute(&format!("INSERT INTO {quoted} VALUES ({index})"))
            .await
            .unwrap();
    }
    let tables = connection.list_tables().await.unwrap();
    for (index, name) in names.iter().enumerate() {
        assert!(tables.iter().any(|table| table.name == *name), "missing {name:?}");
        let columns = connection.fetch_columns(None, name).await.unwrap();
        assert_eq!(columns[0].name, "value");
        let quoted = bookie_core::sql_dialect::quote_ident("mysql", name);
        let result = connection.query(&format!("SELECT value FROM {quoted}")).await.unwrap();
        assert_eq!(result.rows[0][0], Value::Int(index as i64));
    }
}
