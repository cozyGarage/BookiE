#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::Environment;
use bookie_policy::{Decision, PolicyConfig, Principal, StatementClass, classify, evaluate};

fn read_only_decision(sql: &str, driver_id: &str) -> Decision {
    let facts = classify(sql, driver_id);
    evaluate(
        &Principal::human_gui(),
        Environment::Local,
        &facts,
        true,
        &PolicyConfig::default().for_environment(Environment::Local),
        None,
    )
}

#[test]
fn a_clickhouse_cast_to_datetime_with_a_quoted_timezone_is_a_read() {
    let sql = "SELECT CAST(? AS DateTime('UTC'))";
    let facts = classify(sql, "clickhouse");
    assert_eq!(facts.class, StatementClass::Select, "{facts:?}");
    assert!(!facts.writes(), "{facts:?}");
    assert!(
        matches!(read_only_decision(sql, "clickhouse"), Decision::Allow { .. }),
        "{:?}",
        read_only_decision(sql, "clickhouse")
    );
}

#[test]
fn a_postgres_collate_after_a_cast_is_a_read() {
    let sql = r#"SELECT $1::text COLLATE "C""#;
    let facts = classify(sql, "postgres");
    assert_eq!(facts.class, StatementClass::Select, "{facts:?}");
    assert!(!facts.writes(), "{facts:?}");
    assert!(
        matches!(read_only_decision(sql, "postgres"), Decision::Allow { .. }),
        "{:?}",
        read_only_decision(sql, "postgres")
    );
}
