#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{MongodbDriver, opts, start_mongo};
use bookie_core::{DatabaseDriver, OperationControl};

#[tokio::test]
#[ignore = "requires docker"]
async fn list_databases_returns_databases_with_data_and_hides_internal_ones() {
    let (_container, host, port) = start_mongo().await;
    let conn = MongodbDriver.connect(opts(&host, port, "alpha_db")).await.unwrap();
    conn.execute(r#"db.things.insertOne({"a": 1})"#).await.unwrap();

    let names = conn.list_databases().await.unwrap();

    assert!(names.contains(&"alpha_db".to_string()), "{names:?}");
    for hidden in ["admin", "local", "config"] {
        assert!(!names.contains(&hidden.to_string()), "{hidden} leaked: {names:?}");
    }
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(10));
    let bounded = conn.list_databases_bounded_controlled(&control).await.unwrap();
    assert!(!bounded.truncated);
    assert_eq!(bounded.items, names);

    let client = mongodb::Client::with_uri_str(format!("mongodb://{host}:{port}/alpha_db"))
        .await
        .unwrap();
    for db in ["zeta_db", "beta_db"] {
        client.database(db).create_collection("things").await.unwrap();
    }
    let (prefix, truncated) = client
        .list_database_names()
        .sorted_prefix(2, |name| name.ends_with("_db"))
        .await
        .unwrap();
    assert_eq!(prefix, ["alpha_db", "beta_db"]);
    assert!(truncated);
    let (empty, truncated) = client.list_database_names().sorted_prefix(0, |_| false).await.unwrap();
    assert!(empty.is_empty());
    assert!(!truncated);
}
