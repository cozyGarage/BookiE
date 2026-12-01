#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use bookie_policy::{StatementClass, classify};

#[test]
fn a_find_whose_filter_runs_server_side_javascript_is_not_a_plain_read() {
    for sql in [
        r#"db.c.find({"$where":"sleep(60000)||true"})"#,
        r#"db.c.find({"$expr":{"$function":{"body":"function(){return true}","args":[],"lang":"js"}}})"#,
    ] {
        assert_ne!(classify(sql, "mongodb").class, StatementClass::Select, "{sql}");
    }
}

#[test]
fn an_ordinary_find_is_still_a_read() {
    let facts = classify(r#"db.c.find({"a":{"$gt":1}}).limit(5)"#, "mongodb");
    assert_eq!(facts.class, StatementClass::Select);
    assert!(!facts.writes());
}
