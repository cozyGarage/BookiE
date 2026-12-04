use super::{
    ColumnReset, build_keyed_column_reset, build_keyed_update, build_keyed_value_select, build_mongodb_keyed_delete,
    build_mongodb_keyed_update, build_optimistic_keyed_update,
};
use crate::{ColumnInfo, Value};

fn column(name: &str, primary_key: bool) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: "text".into(),
        nullable: !primary_key,
        primary_key,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    }
}

#[test]
fn mongodb_update_guards_edited_fields_with_original_values() {
    let columns = [column("_id", true), column("payload", false)];
    let (sql, params) = build_mongodb_keyed_update(
        Some("appdb"),
        "records",
        &columns,
        &[(1, Value::Text("before".into()), Value::Text("edited".into()))],
        &[Value::Text("id-1".into())],
    )
    .unwrap();
    assert_eq!(
        sql,
        "UPDATE \"appdb\".\"records\" SET \"payload\" = ? WHERE \"_id\" = ? AND \"payload\" = ?"
    );
    assert_eq!(
        params,
        vec![
            Value::Text("edited".into()),
            Value::Text("id-1".into()),
            Value::Text("before".into())
        ]
    );
}

#[test]
fn mongodb_update_keeps_null_original_value_as_guard_parameter() {
    let columns = [column("_id", true), column("payload", false)];
    let (_, params) = build_mongodb_keyed_update(
        Some("appdb"),
        "records",
        &columns,
        &[(1, Value::Null, Value::Text("edited".into()))],
        &[Value::Text("id-1".into())],
    )
    .unwrap();
    assert_eq!(
        params,
        vec![Value::Text("edited".into()), Value::Text("id-1".into()), Value::Null]
    );
}

#[test]
fn mongodb_delete_guards_every_non_key_value_including_null_and_missing() {
    let columns = [column("_id", true), column("nullable", false), column("missing", false)];
    let (sql, params) = build_mongodb_keyed_delete(
        Some("appdb"),
        "records",
        &columns,
        &[
            Value::Json(Box::new(serde_json::Value::String("id-1".into()))),
            Value::Null,
            Value::Undecodable("missing BSON field".into()),
        ],
        &[Value::Json(Box::new(serde_json::Value::String("id-1".into())))],
    )
    .unwrap();
    assert_eq!(
        sql,
        "DELETE FROM \"appdb\".\"records\" WHERE \"_id\" = ? AND \"nullable\" = ? AND \"missing\" = ? AND bookie_mongodb_exact_field_set(?)"
    );
    assert_eq!(
        params,
        vec![
            Value::Json(Box::new(serde_json::Value::String("id-1".into()))),
            Value::Null,
            Value::Undecodable("missing BSON field".into()),
            Value::Json(Box::new(serde_json::json!(["_id", "nullable"])))
        ]
    );
}

#[test]
fn mongodb_delete_refuses_other_undecodable_snapshot_values() {
    let columns = [column("_id", true), column("payload", false)];
    let error = build_mongodb_keyed_delete(
        None,
        "records",
        &columns,
        &[Value::Int(1), Value::Undecodable("NUMERIC".into())],
        &[Value::Int(1)],
    )
    .unwrap_err();
    assert!(matches!(error, crate::sql_dialect::BuildSqlError::UnrepresentableValue { column } if column == "payload"));
}

#[test]
fn mongodb_grid_writes_refuse_missing_primary_key_metadata() {
    let columns = [column("payload", false)];
    assert!(matches!(
        build_mongodb_keyed_update(
            None,
            "records",
            &columns,
            &[(0, Value::Text("before".into()), Value::Text("after".into()))],
            &[],
        ),
        Err(crate::sql_dialect::BuildSqlError::NoPrimaryKey)
    ));
    assert!(matches!(
        build_mongodb_keyed_delete(None, "records", &columns, &[Value::Text("row".into())], &[]),
        Err(crate::sql_dialect::BuildSqlError::NoPrimaryKey)
    ));
}

#[test]
fn ordinary_keyed_updates_keep_the_existing_primary_key_filter() {
    let columns = [column("id", true), column("payload", false)];
    let (sql, params) = build_keyed_update(
        "postgres",
        None,
        "records",
        &columns,
        &[(1, Value::Text("edited".into()))],
        &[Value::Int(7)],
    )
    .unwrap();
    assert_eq!(sql, "UPDATE \"records\" SET \"payload\" = $1 WHERE \"id\" = $2");
    assert_eq!(params, vec![Value::Text("edited".into()), Value::Int(7)]);
}

#[test]
fn optimistic_updates_compare_the_original_value_with_null_safe_dialect_syntax() {
    let mut columns = [column("id", true), column("payload", false)];
    columns[1].nullable = true;
    for (driver, expected) in [
        ("postgres", "\"payload\" IS NOT DISTINCT FROM $3"),
        ("sqlite", "\"payload\" COLLATE BINARY IS NOT DISTINCT FROM ?"),
        ("mysql", "`payload` <=> ?"),
        ("mssql", "[payload] IS NULL"),
    ] {
        let (sql, params) = build_optimistic_keyed_update(
            driver,
            None,
            "records",
            &columns,
            &[(1, Value::Null, Value::Text("edited".into()))],
            &[Value::Int(7)],
        )
        .unwrap();
        assert!(sql.contains(expected), "{driver}: {sql}");
        if driver == "mssql" {
            assert_eq!(params, vec![Value::Text("edited".into()), Value::Int(7)]);
        } else {
            assert_eq!(params.last(), Some(&Value::Null));
        }
        assert_eq!(params.first(), Some(&Value::Text("edited".into())));
    }
}

#[test]
fn mssql_null_original_binary_values_use_an_untyped_is_null_predicate() {
    let mut payload = column("payload", false);
    payload.data_type = "varbinary(max)".into();
    let columns = [column("id", true), payload];
    let (sql, params) = build_optimistic_keyed_update(
        "mssql",
        None,
        "records",
        &columns,
        &[(1, Value::Null, Value::Bytes(Vec::new()))],
        &[Value::Int(7)],
    )
    .unwrap();

    assert_eq!(
        sql,
        "UPDATE [records] SET [payload] = @P1 WHERE [id] = @P2 AND [payload] IS NULL"
    );
    assert_eq!(params, vec![Value::Bytes(Vec::new()), Value::Int(7)]);
}

#[test]
fn mssql_null_binary_edits_use_a_null_literal_for_the_assignment() {
    let mut payload = column("payload", false);
    payload.data_type = "varbinary(max)".into();
    let columns = [column("id", true), payload];
    let (sql, params) = build_optimistic_keyed_update(
        "mssql",
        None,
        "records",
        &columns,
        &[(1, Value::Bytes(Vec::new()), Value::Null)],
        &[Value::Int(7)],
    )
    .unwrap();

    assert_eq!(
        sql,
        "UPDATE [records] SET [payload] = NULL WHERE [id] = @P1 AND (CONVERT(varbinary(max), [payload]) = @P2 AND DATALENGTH([payload]) = DATALENGTH(@P2))"
    );
    assert_eq!(params, vec![Value::Int(7), Value::Bytes(Vec::new())]);
}

#[test]
fn mysql_empty_enum_and_set_keyed_values_use_a_server_empty_string_expression() {
    let mut mood = column("mood", false);
    mood.data_type = "ENUM('', 'ready')".into();
    let mut permissions = column("permissions", false);
    permissions.data_type = "set('read', 'write')".into();
    let columns = [column("id", true), mood, permissions, column("note", false)];
    let (sql, params) = build_keyed_update(
        "mysql",
        None,
        "records",
        &columns,
        &[
            (1, Value::Text(String::new())),
            (2, Value::Text(String::new())),
            (3, Value::Text(String::new())),
        ],
        &[Value::Int(7)],
    )
    .unwrap();

    assert_eq!(
        sql,
        "UPDATE `records` SET `mood` = SPACE(0), `permissions` = SPACE(0), `note` = ? WHERE `id` = ?"
    );
    assert_eq!(params, vec![Value::Text(String::new()), Value::Int(7)]);
}

#[test]
fn keyed_value_select_quotes_target_binds_composite_keys_and_caps_duplicates() {
    let columns = [column("tenant", true), column("id", true), column("payload", false)];
    let (sql, params) = build_keyed_value_select(
        "postgres",
        Some("odd\"schema"),
        "records",
        &columns,
        2,
        &[Value::Text("acme".into()), Value::Int(7)],
    )
    .unwrap();

    assert_eq!(
        sql,
        "SELECT \"payload\" FROM \"odd\"\"schema\".\"records\" WHERE \"tenant\" = $1 AND \"id\" = $2 ORDER BY \"tenant\" ASC, \"id\" ASC LIMIT 2 OFFSET 0"
    );
    assert_eq!(params, vec![Value::Text("acme".into()), Value::Int(7)]);
}

#[test]
fn keyed_value_select_casts_postgres_enum_and_domain_keys() {
    let mut enum_key = column("status", true);
    enum_key.data_type = "status_type".into();
    enum_key.enum_type = Some(crate::QualifiedTypeName {
        schema: "app".into(),
        name: "status_type".into(),
    });
    let mut domain_key = column("domain_status", true);
    domain_key.data_type = "domain_status_type".into();
    domain_key.domain_type = Some(crate::QualifiedTypeName {
        schema: "app".into(),
        name: "domain_status_type".into(),
    });
    let columns = [enum_key, domain_key, column("payload", false)];
    let (sql, params) = build_keyed_value_select(
        "postgres",
        None,
        "records",
        &columns,
        2,
        &[Value::Text("ready".into()), Value::Text("open".into())],
    )
    .unwrap();

    assert_eq!(
        sql,
        "SELECT \"payload\" FROM \"records\" WHERE \"status\" = $1::text::\"app\".\"status_type\" AND \"domain_status\" = $2::text::\"app\".\"domain_status_type\" ORDER BY \"status\" ASC, \"domain_status\" ASC LIMIT 2 OFFSET 0"
    );
    assert_eq!(params, vec![Value::Text("ready".into()), Value::Text("open".into())]);
}

#[test]
fn keyed_value_select_requires_a_primary_key_and_existing_column() {
    let no_key = [column("payload", false)];
    assert!(matches!(
        build_keyed_value_select("postgres", None, "records", &no_key, 0, &[]),
        Err(crate::sql_dialect::BuildSqlError::NoPrimaryKey)
    ));
    let keyed = [column("id", true)];
    assert!(matches!(
        build_keyed_value_select("postgres", None, "records", &keyed, 1, &[Value::Int(1)]),
        Err(crate::sql_dialect::BuildSqlError::StaleColumns)
    ));
}

#[test]
fn single_precision_original_values_are_widened_the_way_the_server_compares_them() {
    let mut columns = [column("id", true), column("ratio", false)];
    for (driver, data_type) in [("mysql", "float"), ("mysql", "float unsigned"), ("mssql", "real")] {
        columns[1].data_type = data_type.into();
        let (_, params) = build_optimistic_keyed_update(
            driver,
            None,
            "records",
            &columns,
            &[(1, Value::Float(0.1), Value::Float(0.2))],
            &[Value::Int(7)],
        )
        .unwrap();
        assert_eq!(
            params.last(),
            Some(&Value::Float(f64::from(0.1_f32))),
            "{driver} {data_type}"
        );
    }
    columns[1].data_type = "double".into();
    let (_, params) = build_optimistic_keyed_update(
        "mysql",
        None,
        "records",
        &columns,
        &[(1, Value::Float(0.1), Value::Float(0.2))],
        &[Value::Int(7)],
    )
    .unwrap();
    assert_eq!(params.last(), Some(&Value::Float(0.1)));
}

#[test]
fn mysql_empty_text_is_written_and_compared_as_a_server_expression() {
    let columns = [column("id", true), column("note", false)];
    let (sql, params) = build_optimistic_keyed_update(
        "mysql",
        None,
        "records",
        &columns,
        &[(1, Value::Text(String::new()), Value::Text(String::new()))],
        &[Value::Int(7)],
    )
    .unwrap();
    assert_eq!(
        sql,
        "UPDATE `records` SET `note` = SPACE(0) WHERE `id` = ? AND CAST(CONVERT(`note` USING utf8mb4) AS BINARY) <=> CAST(SPACE(0) AS BINARY)"
    );
    assert_eq!(params, vec![Value::Int(7)]);
}

#[test]
fn original_text_keys_are_guarded_without_changing_the_key_lookup() {
    let columns = [column("id", true), column("payload", false)];
    for driver in ["postgres", "sqlite", "mysql", "mssql"] {
        let (sql, params) = build_optimistic_keyed_update(
            driver,
            None,
            "records",
            &columns,
            &[(1, Value::Null, Value::Text("edited".into()))],
            &[Value::Text("Ada".into())],
        )
        .unwrap();
        assert_eq!(params[1], Value::Text("Ada".into()));
        assert_eq!(params[2], Value::Text("Ada".into()));
        assert!(!sql.contains("Ada"));
    }
}

#[test]
fn original_postgres_json_text_keeps_source_identity() {
    let mut columns = [column("id", true), column("payload", false)];
    columns[1].data_type = "json".into();
    let original = Value::JsonText("{\"a\":1,\"a\":2}".into());
    let (sql, params) = build_optimistic_keyed_update(
        "postgres",
        None,
        "records",
        &columns,
        &[(1, original.clone(), Value::JsonText("{}".into()))],
        &[Value::Int(7)],
    )
    .unwrap();
    assert!(!sql.contains("jsonb"));
    assert_eq!(params.last(), Some(&original));
}

#[test]
fn a_column_reset_sets_default_or_a_parenthesised_expression_on_the_keyed_row() {
    let columns = [column("id", true), column("payload", false)];
    for (driver, expected) in [
        (
            "postgres",
            "UPDATE \"records\" SET \"payload\" = DEFAULT WHERE \"id\" = $1",
        ),
        ("mysql", "UPDATE `records` SET `payload` = DEFAULT WHERE `id` = ?"),
        ("mssql", "UPDATE [records] SET [payload] = DEFAULT WHERE [id] = @P1"),
    ] {
        let (sql, params) = build_keyed_column_reset(
            driver,
            None,
            "records",
            &columns,
            1,
            &ColumnReset::Default,
            &[Value::Int(7)],
        )
        .unwrap();
        assert!(
            sql.starts_with(expected.split(" WHERE").next().unwrap()),
            "{driver}: {sql}"
        );
        assert_eq!(sql, expected, "{driver}");
        assert_eq!(params, vec![Value::Int(7)]);
    }
    let (sql, _) = build_keyed_column_reset(
        "postgres",
        None,
        "records",
        &columns,
        1,
        &ColumnReset::Expression(" upper(payload) ".into()),
        &[Value::Int(7)],
    )
    .unwrap();
    assert_eq!(
        sql,
        "UPDATE \"records\" SET \"payload\" = (upper(payload)) WHERE \"id\" = $1"
    );
}

#[test]
fn a_column_reset_refuses_default_where_the_dialect_has_none_and_empty_expressions() {
    let columns = [column("id", true), column("payload", false)];
    let pk = [Value::Int(7)];
    assert!(matches!(
        build_keyed_column_reset("sqlite", None, "records", &columns, 1, &ColumnReset::Default, &pk),
        Err(crate::sql_dialect::BuildSqlError::DefaultUnsupported(_))
    ));
    assert!(matches!(
        build_keyed_column_reset(
            "postgres",
            None,
            "records",
            &columns,
            1,
            &ColumnReset::Expression("  ".into()),
            &pk
        ),
        Err(crate::sql_dialect::BuildSqlError::EmptyExpression)
    ));
    assert!(matches!(
        build_keyed_column_reset("postgres", None, "records", &columns, 9, &ColumnReset::Default, &pk),
        Err(crate::sql_dialect::BuildSqlError::StaleColumns)
    ));
}
