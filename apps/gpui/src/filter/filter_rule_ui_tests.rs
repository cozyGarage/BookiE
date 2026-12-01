use bookie_core::{ColumnInfo, FilterOp, FilterRule, FilterValue, TableInfo, Value};

use super::filter_statement;

fn column(name: &str, data_type: &str) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        enum_type: None,
        domain_type: None,
    }
}

fn table() -> TableInfo {
    TableInfo {
        schema: Some("public".into()),
        name: "orders".into(),
    }
}

fn rule(column: &str, op: FilterOp, value: Option<FilterValue>) -> FilterRule {
    FilterRule {
        column: column.into(),
        op,
        value,
    }
}

#[test]
fn a_rule_becomes_a_select_over_the_qualified_table_with_bound_values() {
    let columns = [column("id", "integer"), column("customer", "text")];
    let (sql, params) = filter_statement(
        "postgres",
        &table(),
        &columns,
        &rule("customer", FilterOp::StartsWith, Some(FilterValue::Single("Ad".into()))),
    )
    .unwrap();
    assert!(sql.starts_with("SELECT * FROM \"public\".\"orders\" WHERE "), "{sql}");
    assert!(sql.contains("\"customer\""), "{sql}");
    assert_eq!(params, vec![Value::Text("Ad%".into())]);
}

#[test]
fn between_and_in_bind_one_value_per_bound_and_member() {
    let columns = [column("id", "integer")];
    let between = rule("id", FilterOp::Between, Some(FilterValue::Pair("2".into(), "5".into())));
    assert_eq!(
        filter_statement("postgres", &table(), &columns, &between)
            .unwrap()
            .1
            .len(),
        2
    );
    let list = rule(
        "id",
        FilterOp::In,
        Some(FilterValue::List(vec!["1".into(), "2".into(), "3".into()])),
    );
    assert_eq!(
        filter_statement("postgres", &table(), &columns, &list).unwrap().1.len(),
        3
    );
}

#[test]
fn a_null_test_binds_nothing() {
    let columns = [column("id", "integer")];
    let (sql, params) = filter_statement("postgres", &table(), &columns, &rule("id", FilterOp::IsNull, None)).unwrap();
    assert!(sql.ends_with("IS NULL"), "{sql}");
    assert!(params.is_empty());
}

#[test]
fn an_unknown_column_or_a_value_of_the_wrong_type_is_refused() {
    let columns = [column("id", "integer")];
    let unknown = rule("nope", FilterOp::Eq, Some(FilterValue::Single("1".into())));
    assert!(filter_statement("postgres", &table(), &columns, &unknown).is_err());
    let wrong = rule("id", FilterOp::Eq, Some(FilterValue::Single("abc".into())));
    assert!(filter_statement("postgres", &table(), &columns, &wrong).is_err());
}

#[test]
fn an_operator_that_does_not_fit_the_column_kind_is_refused_by_name() {
    let columns = [column("paid", "boolean"), column("total", "numeric")];
    let on_bool = rule("paid", FilterOp::Contains, Some(FilterValue::Single("t".into())));
    let error = filter_statement("postgres", &table(), &columns, &on_bool).unwrap_err();
    assert!(error.contains("contains") && error.contains("paid"), "{error}");
    let on_number = rule("total", FilterOp::StartsWith, Some(FilterValue::Single("1".into())));
    assert!(filter_statement("postgres", &table(), &columns, &on_number).is_err());
    let fine = rule(
        "total",
        FilterOp::Between,
        Some(FilterValue::Pair("1".into(), "5".into())),
    );
    assert!(filter_statement("postgres", &table(), &columns, &fine).is_ok());
}

#[test]
fn the_operator_choices_narrow_to_the_column_type() {
    use bookie_app_services::filter_catalog::OPERATORS;
    use bookie_core::FilterValueKind;

    let ops = |kind| {
        super::operator_indices(kind)
            .into_iter()
            .map(|index| OPERATORS[index].op)
            .collect::<Vec<_>>()
    };
    assert_eq!(ops(None).len(), OPERATORS.len());
    assert!(ops(Some(FilterValueKind::Text)).contains(&FilterOp::StartsWith));
    assert!(!ops(Some(FilterValueKind::Int)).contains(&FilterOp::StartsWith));
    assert!(ops(Some(FilterValueKind::Int)).contains(&FilterOp::Between));
    assert!(!ops(Some(FilterValueKind::Bool)).contains(&FilterOp::Between));
}

#[test]
fn several_conditions_join_with_and_or_or_and_bind_every_value() {
    use super::filter_set_statement;
    use bookie_core::filter::Combinator;

    let columns = [column("id", "integer"), column("customer", "text")];
    let rules = vec![
        rule("id", FilterOp::Gt, Some(FilterValue::Single("3".into()))),
        rule("customer", FilterOp::StartsWith, Some(FilterValue::Single("Ad".into()))),
    ];
    for (combinator, joiner) in [(Combinator::And, " AND "), (Combinator::Or, " OR ")] {
        let set = bookie_core::FilterSet {
            combinator,
            rules: rules.clone(),
            extra_sql: None,
        };
        let (sql, params) = filter_set_statement("postgres", &table(), &columns, &set).unwrap();
        assert!(sql.contains(joiner), "{sql}");
        assert_eq!(params.len(), 2, "{sql}");
    }
    let wrong = bookie_core::FilterSet {
        rules: vec![rule("id", FilterOp::StartsWith, Some(FilterValue::Single("1".into())))],
        ..Default::default()
    };
    assert!(filter_set_statement("postgres", &table(), &columns, &wrong).is_err());
}
