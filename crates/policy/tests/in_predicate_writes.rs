#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use bookie_policy::{StatementClass, classify};

#[test]
fn an_in_list_and_an_in_subquery_that_only_read_stay_reads() {
    for (sql, engine) in [
        ("SELECT * FROM users WHERE id IN (1, 2, 3)", "postgres"),
        (
            "SELECT * FROM users WHERE id IN (SELECT user_id FROM orders)",
            "postgres",
        ),
        ("SELECT * FROM users WHERE id IN orders_ids", "sqlite"),
    ] {
        let facts = classify(sql, engine);
        assert_eq!(facts.class, StatementClass::Select, "{sql}");
        assert!(!facts.writes(), "{sql}");
    }
}

#[test]
fn a_write_hidden_in_an_in_subquery_is_a_write() {
    let sql = "SELECT * FROM users WHERE id IN (WITH d AS (DELETE FROM users RETURNING id) SELECT id FROM d)";
    let facts = classify(sql, "postgres");
    assert_ne!(facts.class, StatementClass::Select, "{sql}");
    assert!(facts.writes(), "{sql}");
}
