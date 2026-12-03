use super::*;

#[test]
fn a_catalog_type_name_reads_as_the_value_shape_it_stores() {
    assert_eq!(column_kind("BIGINT"), ColumnKind::Int);
    assert_eq!(column_kind("integer"), ColumnKind::Int);
    assert_eq!(column_kind("Int128"), ColumnKind::Text);
    assert_eq!(column_kind("UInt128"), ColumnKind::Text);
    assert_eq!(column_kind("bigserial"), ColumnKind::Int);
    assert_eq!(column_kind("INTERVAL"), ColumnKind::Text);
    assert_eq!(column_kind("point"), ColumnKind::Text);
    assert_eq!(column_kind("VARCHAR(255)"), ColumnKind::Text);
    assert_eq!(column_kind("numeric(10,2)"), ColumnKind::Decimal);
    assert_eq!(column_kind("integer[]"), ColumnKind::Text);
    assert_eq!(column_kind("float8[]"), ColumnKind::Text);
    assert_eq!(column_kind("bytea[]"), ColumnKind::Text);
    assert_eq!(column_kind("uuid[]"), ColumnKind::Text);
    assert_eq!(column_kind("numeric ARRAY"), ColumnKind::Text);
    assert_eq!(column_kind("double precision"), ColumnKind::Float);
    assert_eq!(column_kind("boolean"), ColumnKind::Bool);
    assert_eq!(column_kind("date"), ColumnKind::Date);
    assert_eq!(column_kind("time without time zone"), ColumnKind::Time);
    assert_eq!(column_kind("TIMETZ"), ColumnKind::Text);
    assert_eq!(column_kind("TIME WITH TIME ZONE"), ColumnKind::Text);
    assert_eq!(column_kind("TIME(6) WITH TIME ZONE"), ColumnKind::Text);
    assert_eq!(column_kind("timestamp"), ColumnKind::DateTime);
    assert_eq!(column_kind("timestamp with time zone"), ColumnKind::TimestampTz);
    assert_eq!(column_kind("timestamptz"), ColumnKind::TimestampTz);
    assert_eq!(column_kind("uuid"), ColumnKind::Uuid);
    assert_eq!(column_kind("jsonb"), ColumnKind::Json);
    assert_eq!(column_kind("bytea"), ColumnKind::Bytes);
    assert_eq!(column_kind("BLOB"), ColumnKind::Bytes);
    assert_eq!(column_kind("BINARY(16)"), ColumnKind::Bytes);
    assert_eq!(column_kind("VARBINARY(32)"), ColumnKind::Bytes);
    assert_eq!(column_kind("IMAGE"), ColumnKind::Bytes);
}

#[test]
fn only_integer_type_names_read_as_integer_columns() {
    for name in [
        "int",
        "INT",
        "integer",
        "tinyint",
        "tinyint(1)",
        "smallint",
        "mediumint",
        "bigint",
        "int(11)",
        "int unsigned",
        "bigint(20) unsigned zerofill",
        "int2",
        "int4",
        "int8",
        "serial",
        "smallserial",
        "serial8",
        "Int8",
        "UInt16",
        "UInt64",
    ] {
        assert_eq!(column_kind(name), ColumnKind::Int, "{name}");
    }
    for name in [
        "tinytext",
        "multipoint",
        "int4range",
        "int8range",
        "int4multirange",
        "IntervalDay",
        "Int256",
        "UInt256",
    ] {
        assert_eq!(column_kind(name), ColumnKind::Text, "{name}");
    }
}

#[test]
fn mysql_boolean_spellings_round_trip_through_tinyint_one_without_losing_integer_values() {
    let boolean_alias = column("active", "tinyint(1)");
    for (text, expected) in [("true", 1), ("TRUE", 1), ("false", 0), ("FALSE", 0)] {
        assert_eq!(
            import_one(boolean_alias.clone(), text, "mysql"),
            Ok(Value::Int(expected)),
            "MySQL BOOLEAN export spelling {text:?} should import as its TINYINT(1) value"
        );
    }
    assert_eq!(
        import_one(column("active", "TINYINT(1)"), "true", "mysql"),
        Ok(Value::Int(1)),
        "catalog type matching is case-insensitive"
    );
    assert_eq!(
        import_one(column("active", "TINYINT(1) UNSIGNED"), "true", "mysql"),
        Ok(Value::Int(1)),
        "catalog modifiers are case-insensitive"
    );

    for (text, expected) in [("2", 2), ("-1", -1)] {
        assert_eq!(
            import_one(boolean_alias.clone(), text, "mysql"),
            Ok(Value::Int(expected)),
            "numeric TINYINT(1) values must remain integers"
        );
    }

    assert_eq!(
        import_one(column("value", "tinyint(2)"), "true", "mysql"),
        Err(CellError::NotAnInteger),
        "the fallback should not accept boolean spellings for wider TINYINT columns"
    );
}

#[test]
fn xlsx_boolean_cells_round_trip_through_mysql_tinyint_one() {
    use crate::import::text_rows::WorkbookValue;

    let mut rows = crate::import::TextRows::default();
    rows.push_workbook_row([
        ("true", Some(WorkbookValue::Bool(true)), true),
        ("false", Some(WorkbookValue::Bool(false)), true),
    ])
    .expect("small workbook row fits");
    let row = rows.get(0).expect("one workbook row");
    let values = row_to_values_for_driver(
        &row,
        &[Some(0), Some(1)],
        &[column("active", "tinyint(1)"), column("inactive", "tinyint(1)")],
        &CsvImportOptions::default(),
        2,
        "mysql",
    )
    .expect("workbook booleans should import into MySQL BOOLEAN aliases");

    assert_eq!(values, vec![Value::Int(1), Value::Int(0)]);
}

fn import_one(column: ColumnInfo, text: &str, driver: &str) -> Result<Value, CellError> {
    row_to_values_for_driver(
        &[text.to_owned()],
        &[Some(0)],
        &[column],
        &CsvImportOptions::default(),
        2,
        driver,
    )
    .map(|mut values| values.remove(0))
    .map_err(|error| error.reason)
}

#[test]
fn an_enum_or_domain_column_reads_its_value_as_text_whatever_its_name_says() {
    for name in [
        "print_state",
        "maintenance_status",
        "meeting_time",
        "json_kind",
        "uuid_style",
        "bool_flag",
    ] {
        let mut enum_column = column("v", name);
        enum_column.enum_type = Some(crate::QualifiedTypeName {
            schema: "public".into(),
            name: name.into(),
        });
        assert_eq!(
            import_one(enum_column, "queued", "postgres"),
            Ok(Value::Text("queued".into())),
            "{name}"
        );
    }
    let mut domain_column = column("v", "positive_int");
    domain_column.domain_type = Some(crate::QualifiedTypeName {
        schema: "public".into(),
        name: "positive_int".into(),
    });
    assert_eq!(import_one(domain_column, "5", "postgres"), Ok(Value::Text("5".into())));
}

#[test]
fn postgres_bit_strings_and_ranges_stay_text() {
    for (data_type, text) in [
        ("bit(3)", "101"),
        ("bit varying(5)", "10101"),
        ("int4range", "[1,5)"),
        ("daterange", "[2026-01-01,2026-02-01)"),
        ("tstzmultirange", "{[2026-01-01,2026-02-01)}"),
    ] {
        assert_eq!(
            import_one(column("v", data_type), text, "postgres"),
            Ok(Value::Text(text.into())),
            "{data_type}"
        );
    }
}

#[test]
fn a_mysql_bit_column_is_still_a_flag() {
    assert_eq!(import_one(column("v", "bit(1)"), "1", "mysql"), Ok(Value::Bool(true)));
}

#[test]
fn unsigned_64_bit_csv_values_keep_all_decimal_digits() {
    let maximum = "18446744073709551615";
    for (data_type, driver) in [
        ("BIGINT UNSIGNED", "mysql"),
        ("BIGINT(20) UNSIGNED", "mysql"),
        ("UBIGINT", "duckdb"),
        ("UInt64", "clickhouse"),
        ("Nullable(UInt64)", "clickhouse"),
    ] {
        assert_eq!(
            import_one(column("v", data_type), maximum, driver),
            Ok(Value::Text(maximum.into())),
            "{driver} {data_type} must not overflow signed i64"
        );
        assert_eq!(
            import_one(column("v", data_type), "18446744073709551616", driver),
            Err(CellError::NotAnInteger),
            "{driver} {data_type} must reject values above u64"
        );
        assert_eq!(
            import_one(column("v", data_type), "not a number", driver),
            Err(CellError::NotAnInteger),
            "{driver} {data_type} must reject non-integers"
        );
    }
}
