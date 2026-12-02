use super::*;

#[test]
fn postgres_table_without_pk_orders_by_physical_table_and_tuple() {
    assert_eq!(
        resolved_order_by("postgres", &[column("name", false)], &[], true).as_deref(),
        Some("tableoid ASC, ctid ASC")
    );
}

#[test]
fn postgres_table_without_pk_uses_physical_identity_as_sort_tie_breaker() {
    assert_eq!(
        resolved_order_by("postgres", &[column("name", false)], &[(0, false)], true).as_deref(),
        Some("\"name\" DESC NULLS LAST, tableoid ASC, ctid ASC")
    );
}

#[test]
fn descending_nullable_sort_keeps_the_same_order_when_paging_backwards() {
    let columns = [column("id", true), column("rank", false)];
    let target = BrowseTarget {
        driver_id: "postgres",
        schema: None,
        table: "items",
        columns: &columns,
        filter: &FilterSet::default(),
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: true,
    };
    for page in [
        target.page(20_000, 25, Some((1, false)), Some(&[Value::Int(4)])),
        target.page_before(20_000, 25, Some((1, false)), Some(&[Value::Int(4)])),
    ] {
        let PageQuery::Sql(page) = page.unwrap() else {
            panic!("expected sorted SQL")
        };
        assert!(
            page.sql
                .ends_with("ORDER BY \"rank\" DESC NULLS LAST, \"id\" ASC LIMIT 25 OFFSET 20000")
        );
        assert!(!page.reverse_rows);
    }
}

#[test]
fn non_postgres_table_without_pk_or_sort_keeps_native_ordering() {
    assert_eq!(resolved_order_by("mysql", &[column("name", false)], &[], true), None);
}

#[test]
fn non_postgres_explicit_sort_does_not_emit_postgres_null_ordering() {
    assert_eq!(
        resolved_order_by("mysql", &[column("name", false)], &[(0, true)], false).as_deref(),
        Some("`name` ASC")
    );
}

#[test]
fn postgres_unkeyed_browse_pages_have_a_stable_generated_order() {
    let columns = [column("group_name", false)];
    let filter = FilterSet::default();
    let target = BrowseTarget {
        driver_id: "postgres",
        schema: Some("public"),
        table: "items",
        columns: &columns,
        filter: &filter,
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: true,
    };
    let PageQuery::Sql(page) = target.page_by_row_id(50, 50, None, None).unwrap() else {
        panic!("PostgreSQL unkeyed browse pages require ordered SQL")
    };
    assert!(page.sql.ends_with("ORDER BY tableoid ASC, ctid ASC LIMIT 50 OFFSET 50"));
}

#[test]
fn custom_browse_page_size_is_used_as_the_exact_limit() {
    let columns = [column("group_name", false)];
    let filter = FilterSet::default();
    let target = BrowseTarget {
        driver_id: "postgres",
        schema: Some("public"),
        table: "items",
        columns: &columns,
        filter: &filter,
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: true,
    };
    let PageQuery::Sql(page) = target.page_by_row_id(0, 2_347, None, None).unwrap() else {
        panic!("PostgreSQL unkeyed browse pages require ordered SQL")
    };
    assert!(
        page.sql
            .ends_with("ORDER BY tableoid ASC, ctid ASC LIMIT 2347 OFFSET 0")
    );
}

#[test]
fn a_page_without_the_row_id_order_never_mentions_ctid_so_a_view_still_browses() {
    let columns = [column("group_name", false)];
    let filter = FilterSet::default();
    let target = BrowseTarget {
        driver_id: "postgres",
        schema: Some("public"),
        table: "some_view",
        columns: &columns,
        filter: &filter,
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: true,
    };
    assert!(matches!(target.page(50, 50, None, None).unwrap(), PageQuery::Native));
    let PageQuery::Sql(sorted) = target.page(0, 50, Some((0, true)), None).unwrap() else {
        panic!("a sorted page runs as SQL")
    };
    assert!(!sorted.sql.contains("ctid"), "{}", sorted.sql);
}
