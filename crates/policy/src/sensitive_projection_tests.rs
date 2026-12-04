use super::*;

fn sensitive_patterns() -> Vec<String> {
    crate::mask::DEFAULT_SENSITIVE_PATTERNS
        .iter()
        .map(|p| (*p).to_string())
        .collect()
}

#[test]
fn an_aliased_sensitive_column_is_flagged() {
    let positions = sensitive_projection("SELECT pan AS p FROM cards", "postgres", &sensitive_patterns(), 1);
    assert_eq!(positions, vec![true]);
}

#[test]
fn a_sensitive_column_wrapped_in_an_expression_is_flagged() {
    let positions = sensitive_projection(
        "SELECT substr(pan,1,8) FROM cards",
        "postgres",
        &sensitive_patterns(),
        1,
    );
    assert_eq!(positions, vec![true]);
}

#[test]
fn a_wildcard_over_a_derived_table_sees_through_to_the_inner_alias() {
    let positions = sensitive_projection(
        "SELECT * FROM (SELECT pan AS v FROM cards) t",
        "postgres",
        &sensitive_patterns(),
        1,
    );
    assert_eq!(positions, vec![true]);
}

#[test]
fn a_wildcard_over_a_derived_table_keeps_unrelated_columns_visible() {
    let positions = sensitive_projection(
        "SELECT * FROM (SELECT amount AS a FROM orders) t",
        "postgres",
        &sensitive_patterns(),
        1,
    );
    assert_eq!(positions, vec![false]);
}

#[test]
fn a_wildcard_over_a_derived_join_is_redacted_fail_closed() {
    let positions = sensitive_projection(
        "SELECT * FROM (SELECT amount AS a FROM orders) t JOIN audit_log ON t.a = audit_log.amount",
        "postgres",
        &sensitive_patterns(),
        1,
    );
    assert_eq!(positions, vec![true]);
}

#[test]
fn a_sensitive_identifier_with_underscores_keeps_its_full_name() {
    let patterns = vec!["credit_card_number".to_string()];
    let positions = sensitive_projection(
        "SELECT credit_card_number AS safe_label FROM accounts",
        "postgres",
        &patterns,
        1,
    );
    assert_eq!(positions, vec![true]);
}

#[test]
fn an_unrelated_column_is_not_flagged() {
    let positions = sensitive_projection("SELECT amount AS a FROM orders", "postgres", &sensitive_patterns(), 1);
    assert_eq!(positions, vec![false]);
}

#[test]
fn a_plain_explain_of_a_query_keeps_plan_output_redacted() {
    let positions = sensitive_projection(
        "EXPLAIN SELECT * FROM cards WHERE pan = '4111111111111111'",
        "postgres",
        &sensitive_patterns(),
        1,
    );
    assert_eq!(positions, vec![true]);
}

#[test]
fn explain_analyze_and_non_query_plans_remain_redacted() {
    for sql in ["EXPLAIN ANALYZE SELECT * FROM cards", "EXPLAIN DELETE FROM cards"] {
        assert_eq!(
            sensitive_projection(sql, "postgres", &sensitive_patterns(), 1),
            vec![true],
            "{sql}"
        );
    }
}

#[test]
fn a_plain_wildcard_over_a_real_table_is_redacted_fail_closed() {
    assert_eq!(
        sensitive_projection("SELECT * FROM cards", "postgres", &sensitive_patterns(), 2),
        vec![true; 2]
    );
}

#[test]
fn a_cte_wildcard_is_redacted_fail_closed() {
    let sql = "WITH d AS (SELECT pan AS p FROM cards) SELECT * FROM d";
    assert_eq!(
        sensitive_projection(sql, "postgres", &sensitive_patterns(), 1),
        vec![true]
    );
}

#[test]
fn a_cte_alias_keeps_sensitive_lineage() {
    let positions = sensitive_projection(
        "WITH d AS (SELECT pan AS p FROM cards) SELECT p FROM d",
        "postgres",
        &sensitive_patterns(),
        1,
    );
    assert_eq!(positions, vec![true]);
}

#[test]
fn a_union_masks_the_output_when_any_branch_is_sensitive() {
    let positions = sensitive_projection(
        "SELECT pan AS p FROM cards UNION ALL SELECT label AS p FROM archives",
        "postgres",
        &sensitive_patterns(),
        1,
    );
    assert_eq!(positions, vec![true]);
}

#[test]
fn row_to_json_of_a_record_is_treated_as_sensitive() {
    let positions = sensitive_projection(
        "SELECT row_to_json(c) FROM cards c",
        "postgres",
        &sensitive_patterns(),
        1,
    );
    assert_eq!(positions, vec![true]);
}

#[test]
fn record_serialization_matching_requires_a_function_name_boundary_and_call() {
    let patterns = sensitive_patterns();
    assert_eq!(
        sensitive_projection(
            "SELECT pg_catalog.row_to_json(c) FROM cards c",
            "postgres",
            &patterns,
            1
        ),
        vec![true]
    );

    for sql in [
        "SELECT my_row_to_json(amount) FROM orders",
        "SELECT userrow_to_json(amount) FROM orders",
        "SELECT 'row_to_json' AS label FROM orders",
    ] {
        assert_eq!(
            sensitive_projection(sql, "postgres", &patterns, 1),
            vec![false],
            "{sql}"
        );
    }
}

#[test]
fn postgres_xml_serializers_are_treated_as_sensitive() {
    for sql in [
        "SELECT table_to_xml('cards'::regclass, true, false, '')",
        "SELECT table_to_xml_and_xmlschema('cards'::regclass, true, false, '')",
        "SELECT schema_to_xml('public', true, false, '')",
        "SELECT schema_to_xml_and_xmlschema('public', true, false, '')",
        "SELECT database_to_xml(true, false, '')",
        "SELECT database_to_xml_and_xmlschema(true, false, '')",
        "SELECT query_to_xml('SELECT pan FROM cards', true, false, '')",
        "SELECT query_to_xml_and_xmlschema('SELECT pan FROM cards', true, false, '')",
        "SELECT cursor_to_xml('sensitive_rows', true, false, '')",
        "SELECT cursor_to_xml_and_xmlschema('sensitive_rows', true, false, '')",
    ] {
        assert_eq!(
            sensitive_projection(sql, "postgres", &sensitive_patterns(), 1),
            vec![true],
            "{sql}"
        );
    }
}

#[test]
fn a_returning_alias_keeps_sensitive_lineage() {
    let positions = sensitive_projection(
        "INSERT INTO cards (pan) VALUES ('4111111111111111') RETURNING pan AS p",
        "postgres",
        &sensitive_patterns(),
        1,
    );
    assert_eq!(positions, vec![true]);
}

#[test]
fn unrecognized_query_shapes_redact_their_result_values() {
    let patterns = sensitive_patterns();
    for sql in [
        "WITH d AS (SELECT pan AS p FROM cards) SELECT p FROM d",
        "SELECT pan AS p FROM cards UNION ALL SELECT label AS p FROM archives",
        "SELECT row_to_json(c) FROM cards c",
        "INSERT INTO cards (pan) VALUES ('4111111111111111') RETURNING pan AS p",
    ] {
        let positions = sensitive_projection(sql, "postgres", &patterns, 1);
        let result = bookie_core::QueryResult {
            columns: vec![bookie_core::ColumnInfo {
                name: "p".into(),
                data_type: "text".into(),
                nullable: true,
                primary_key: false,
                is_auto_increment: false,
                default_value: None,
                is_generated: false,
                comment: None,
                collation: None,
                ddl_data_type: None,
                enum_type: None,
                domain_type: None,
            }],
            rows: vec![vec![bookie_core::Value::Text("sensitive".into())]].into(),
            truncated: false,
        };
        let masked = crate::mask::apply_masking(result, &patterns, Some(&positions));
        assert_eq!(
            masked.rows[0][0],
            bookie_core::Value::Text("***REDACTED***".into()),
            "{sql}"
        );
    }
}

#[test]
fn set_operations_and_nested_ctes_fail_closed_for_sensitive_lineage() {
    for sql in [
        "SELECT pan AS p FROM cards INTERSECT SELECT label AS p FROM archives",
        "SELECT pan AS p FROM cards EXCEPT SELECT label AS p FROM archives",
        "WITH outer_q AS (WITH inner_q AS (SELECT pan AS p FROM cards) SELECT p FROM inner_q) SELECT p FROM outer_q",
        "SELECT to_json(c) FROM cards c",
        "SELECT jsonb_build_object('pan', pan) FROM cards",
        "SELECT json_agg(c) FROM cards c",
        "SELECT \"json_agg\"(c) FROM cards c",
        "SELECT jsonb_agg(c) FROM cards c",
        "SELECT json_object_agg('row', c) FROM cards c",
        "SELECT jsonb_object_agg('row', c) FROM cards c",
    ] {
        assert_eq!(
            sensitive_projection(sql, "postgres", &sensitive_patterns(), 1),
            vec![true],
            "{sql}"
        );
    }
}
#[test]
fn hidden_source_names_are_redacted() {
    for sql in [
        "SELECT (SELECT p FROM cards AS c(p)) AS payload",
        "SELECT d.p FROM (SELECT pan AS p FROM cards) d",
        "SELECT d.payload FROM (SELECT json_agg(c) AS payload FROM cards c) d",
        "SELECT c.p FROM cards AS c(p)",
        "SELECT c FROM cards c",
        "SELECT array_agg(c) FROM cards c",
        "SELECT CAST(c AS text) FROM cards c",
        "SELECT CAST(array_agg(c.*) AS text) FROM cards c",
        "SELECT array_agg(\"κ\") FROM cards AS \"κ\"",
        "SELECT p FROM cards c JOIN (SELECT pan AS p FROM cards) d ON true",
    ] {
        assert_eq!(
            sensitive_projection(sql, "postgres", &sensitive_patterns(), 1),
            vec![true],
            "{sql}"
        );
    }
}

#[test]
fn ordinary_qualified_columns_remain_visible() {
    for sql in [
        "SELECT c.amount AS a FROM cards c",
        "SELECT sum(c.amount) AS a FROM cards c",
        "SELECT amount AS a FROM cards",
        "SELECT count(*) AS a FROM cards c",
    ] {
        assert_eq!(
            sensitive_projection(sql, "postgres", &sensitive_patterns(), 1),
            vec![false],
            "{sql}"
        );
    }
}

#[test]
fn a_statistics_catalog_masks_every_column() {
    for (sql, driver) in [
        (
            "SELECT histogram_bounds FROM pg_stats WHERE attname = 'pan'",
            "postgres",
        ),
        ("SELECT s.most_common_vals FROM pg_catalog.pg_stats s", "postgres"),
        ("SELECT stavalues1 FROM pg_statistic", "postgres"),
        (
            "SELECT (SELECT max(most_common_vals::text) FROM pg_stats_ext) AS v",
            "postgres",
        ),
        ("SELECT histogram FROM information_schema.column_statistics", "mysql"),
        ("SELECT min_value FROM mysql.column_stats", "mysql"),
        ("SELECT range_high_key FROM sys.dm_db_stats_histogram(1, 1)", "mssql"),
        ("SELECT sample FROM sqlite_stat4", "sqlite"),
        ("SELECT endpoint_actual_value FROM all_tab_histograms", "oracle"),
        ("SELECT low_value FROM user_tab_col_statistics", "oracle"),
    ] {
        assert_eq!(
            sensitive_projection(sql, driver, &sensitive_patterns(), 1),
            vec![true],
            "{driver}: {sql}"
        );
    }
}

#[test]
fn an_ordinary_catalog_keeps_its_columns_visible() {
    let positions = sensitive_projection("SELECT relname FROM pg_class", "postgres", &sensitive_patterns(), 1);
    assert_eq!(positions, vec![false]);
}
