use super::*;

fn columns() -> Vec<ColumnInfo> {
    vec![column("id", true), column("label", false), column("x\"]`y", false)]
}

#[test]
fn multi_key_sort_keeps_key_order_and_appends_the_unselected_primary_key() {
    assert_eq!(
        resolved_order_by("postgres", &columns(), &[(1, false), (2, true)], false).as_deref(),
        Some("\"label\" DESC NULLS LAST, \"x\"\"]`y\" ASC NULLS LAST, \"id\" ASC")
    );
}

#[test]
fn multi_key_sort_quotes_every_key_for_each_driver_kind() {
    let order = [(2, true), (1, false)];
    for (driver, expected) in [
        ("mysql", "`x\"]``y` ASC, `label` DESC, `id` ASC"),
        ("clickhouse", "`x\"]``y` ASC, `label` DESC, `id` ASC"),
        ("mssql", "[x\"]]`y] ASC, [label] DESC, [id] ASC"),
        ("sqlite", "\"x\"\"]`y\" ASC, \"label\" DESC, \"id\" ASC"),
    ] {
        assert_eq!(
            resolved_order_by(driver, &columns(), &order, false).as_deref(),
            Some(expected),
            "{driver}"
        );
    }
}

#[test]
fn multi_key_sort_with_the_primary_key_in_the_middle_does_not_repeat_it() {
    assert_eq!(
        resolved_order_by("sqlite", &columns(), &[(1, true), (0, false), (2, true)], false).as_deref(),
        Some("\"label\" ASC, \"id\" DESC, \"x\"\"]`y\" ASC")
    );
}

#[test]
fn a_repeated_sort_column_is_ordered_once_at_its_first_position() {
    assert_eq!(
        resolved_order_by("sqlite", &columns(), &[(1, true), (1, false)], false).as_deref(),
        Some("\"label\" ASC, \"id\" ASC")
    );
}

#[test]
fn multi_key_page_orders_by_every_key_and_skips_keyset_paging() {
    let columns = columns();
    let filter = FilterSet::default();
    let target = BrowseTarget {
        driver_id: "sqlite",
        schema: None,
        table: "items",
        columns: &columns,
        filter: &filter,
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: false,
    };
    let cursor = [Value::Int(5)];
    let PageQuery::Sql(page) = target
        .page_ordered(KEYSET_OFFSET_THRESHOLD, 25, &[(1, false), (0, true)], Some(&cursor))
        .unwrap()
    else {
        panic!("a sorted page runs as SQL")
    };
    assert!(
        page.sql.contains("ORDER BY \"label\" DESC, \"id\" ASC LIMIT 25"),
        "{}",
        page.sql
    );
    assert!(!page.sql.contains("WHERE"), "{}", page.sql);
}

#[test]
fn a_cassandra_where_page_has_no_key_order_or_offset_clause() {
    let columns = columns();
    assert_eq!(resolved_order_by("cassandra", &columns, &[], false), None);
    let filter = FilterSet {
        extra_sql: Some("\"label\" = 'x'".into()),
        ..FilterSet::default()
    };
    let target = BrowseTarget {
        driver_id: "cassandra",
        schema: Some("app"),
        table: "items",
        columns: &columns,
        filter: &filter,
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: false,
    };
    let PageQuery::Sql(query) = target.page_ordered(0, 101, &[], None).unwrap() else {
        panic!("a filtered page is SQL");
    };
    assert!(query.sql.ends_with(" LIMIT 101"), "{}", query.sql);
    assert!(
        !query.sql.contains("ORDER BY") && !query.sql.contains("OFFSET"),
        "{}",
        query.sql
    );
}
