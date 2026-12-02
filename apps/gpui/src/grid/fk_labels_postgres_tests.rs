use std::sync::Arc;

use bookie_core::{TableInfo, Value};
use bookie_gpui::live::{LiveSession, Origin};
use bookie_gpui::source::Source;
use tokio_util::sync::CancellationToken;

use super::load_labels;

#[test]
#[ignore = "requires disposable loopback PostgreSQL, set SMOKE_PG_* and load gpui_fk_labels.sql"]
fn postgres_composite_labels_preserve_typed_keys() {
    let mut saved = bookie_app_services::scripted_driver::saved_connection();
    saved.driver_id = "postgres".into();
    saved.host = "127.0.0.1".into();
    saved.port = std::env::var("SMOKE_PG_PORT").unwrap().parse().unwrap();
    saved.database = "postgres".into();
    saved.username = "postgres".into();
    let profile = if option_env!("BOOKIE_PROFILE") == Some("development") {
        "bookie-devel"
    } else {
        "bookie"
    };
    let config = bookie_app_services::isolated_test_state_dir()
        .unwrap()
        .join("config")
        .join(profile);
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("connections.json"),
        serde_json::to_vec(&serde_json::json!({"version": 2, "connections": [saved]})).unwrap(),
    )
    .unwrap();
    let live = LiveSession::open(&Origin::Saved(saved.id.to_string())).unwrap();
    let table = TableInfo {
        schema: Some("fk_label_fixture".into()),
        name: "child".into(),
    };
    let cancel = CancellationToken::new();
    let source: Source = Arc::new(live.load_table_controlled(&table, 100, &cancel).unwrap());
    assert_eq!(source.total(), 2);
    let tenant = source
        .columns()
        .iter()
        .position(|column| column.name == "tenant")
        .unwrap();
    let id = source
        .columns()
        .iter()
        .position(|column| column.name == "parent_id")
        .unwrap();
    let labels = load_labels(&live, &table, source.clone(), vec![0, 1], &cancel).unwrap();
    for index in 0..2 {
        let row = source.row(index);
        let expected = match &row[tenant] {
            Value::Int(1) => "Ada",
            Value::Int(2) => "Grace",
            other => panic!("unexpected tenant: {other:?}"),
        };
        assert_eq!(row[id], Value::Int(12));
        assert_eq!(
            labels.get(index, id, &row[id], |column| row.get(column).cloned()),
            Some(expected)
        );
    }
}
