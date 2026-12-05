#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::{CatalogObjectKind, ConnectOptions, DatabaseDriver};
use drivers_sqlite::SqliteDriver;
use tempfile::TempDir;

#[tokio::test]
async fn triggers_are_listed_with_their_table_and_show_their_definition() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("main.db").to_string_lossy().to_string();
    let _ = std::fs::File::create(&path);
    assert_eq!(SqliteDriver.catalog_object_kinds(), [CatalogObjectKind::Trigger]);
    let connection = SqliteDriver
        .connect(ConnectOptions {
            database: path,
            ..Default::default()
        })
        .await
        .unwrap();
    for sql in [
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, total INTEGER)",
        "CREATE TRIGGER \"odd trg\" AFTER INSERT ON orders BEGIN UPDATE orders SET total = 41 WHERE id = NEW.id; END",
    ] {
        connection.execute(sql).await.unwrap();
    }

    let listed = connection.list_objects(CatalogObjectKind::Trigger, None).await.unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].name, "odd trg");
    assert_eq!(listed[0].schema.as_deref(), Some("main"));
    assert_eq!(listed[0].detail.as_deref(), Some("on orders"));

    let (schema, table, name) = bookie_app_services::catalog::trigger_target(&listed[0]).unwrap();
    let definition = connection
        .trigger_definition(schema.as_deref(), &table, &name)
        .await
        .unwrap()
        .expect("the listed trigger has a definition");
    assert!(definition.contains("total = 41"), "{definition}");
    assert!(connection.list_objects(CatalogObjectKind::Routine, None).await.is_err());
}
