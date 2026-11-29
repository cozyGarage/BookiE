#![allow(clippy::unwrap_used)]

use bookie_core::{ConnectOptions, Value};
use drivers_registry::default_registry;

#[tokio::test]
async fn gpui_registry_preserves_duckdb_timetz_offsets() {
    let driver = default_registry().get("duckdb").unwrap();
    let connection = driver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let result = connection
        .query("SELECT '13:45:30+05:30'::TIMETZ, '01:02:03.1234-05:45:12'::TIMETZ, NULL::TIMETZ")
        .await
        .unwrap();

    assert_eq!(
        result.rows.first().unwrap(),
        &[
            Value::Text("13:45:30+05:30".into()),
            Value::Text("01:02:03.1234-05:45:12".into()),
            Value::Null,
        ]
    );
}
