#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{connect, start_mssql};
use bookie_core::OperationControl;

#[tokio::test]
#[ignore = "requires docker"]
async fn list_databases_returns_user_databases_and_hides_system_databases() {
    let (_c, opts) = start_mssql().await;
    let conn = connect(opts).await;
    conn.execute("CREATE DATABASE alpha_db").await.unwrap();

    let names = conn.list_databases().await.unwrap();

    assert!(names.contains(&"alpha_db".to_string()), "{names:?}");
    for hidden in ["master", "tempdb", "model", "msdb"] {
        assert!(!names.contains(&hidden.to_string()), "{hidden} leaked: {names:?}");
    }
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(10));
    let bounded = conn.list_databases_bounded_controlled(&control).await.unwrap();
    assert!(!bounded.truncated);
    assert_eq!(bounded.items, names);
}
