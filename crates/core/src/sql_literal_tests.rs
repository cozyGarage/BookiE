use super::*;

#[test]
fn postgres_backslash_literals_do_not_depend_on_session_mode() {
    assert_eq!(
        render_sql_literal("postgres", &Value::Text(r"back\nslash\end'quote".into())).unwrap(),
        r#"E'back\\nslash\\end''quote'"#
    );
}

#[test]
fn value_contract_postgres_dates_preserve_eras_and_extended_years() {
    for (year, expected) in [
        (0, "0001-02-03 BC"),
        (-1, "0002-02-03 BC"),
        (-4712, "4713-02-03 BC"),
        (10000, "10000-02-03"),
        (262000, "262000-02-03"),
    ] {
        let date = chrono::NaiveDate::from_ymd_opt(year, 2, 3).unwrap();
        assert_eq!(
            render_sql_literal("postgres", &Value::Date(date)).unwrap(),
            format!("'{expected}'")
        );
        let (body, era) = expected
            .strip_suffix(" BC")
            .map_or((expected, ""), |body| (body, " BC"));
        let stamp = date.and_hms_micro_opt(12, 34, 56, 123456).unwrap();
        assert_eq!(
            render_sql_literal("postgres", &Value::DateTime(stamp)).unwrap(),
            format!("'{body} 12:34:56.123456{era}'")
        );
        assert_eq!(
            render_sql_literal("postgres", &Value::TimestampTz(stamp.and_utc())).unwrap(),
            format!("'{body} 12:34:56.123456+00:00{era}'")
        );
        assert_eq!(
            render_sql_literal("sqlite", &Value::Date(date)).unwrap(),
            format!("'{}'", date.format("%Y-%m-%d"))
        );
    }
    for year in [1, 2026, 9999] {
        let date = chrono::NaiveDate::from_ymd_opt(year, 2, 3).unwrap();
        assert_eq!(postgres_extended_temporal_text(&Value::Date(date)), None);
        assert_eq!(
            render_sql_literal("postgres", &Value::Date(date)).unwrap(),
            format!("'{year:04}-02-03'")
        );
    }
    assert_eq!(postgres_extended_temporal_text(&Value::Text("0000-02-03".into())), None);
}

fn column(name: &str) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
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
    }
}

fn generated(name: &str) -> ColumnInfo {
    ColumnInfo {
        is_generated: true,
        comment: None,
        ..column(name)
    }
}

#[test]
fn value_contract_numeric_literals_avoid_implicit_decimal_and_float_conversions() {
    let decimal = Value::Decimal("99999999999999999999.99999999".parse().unwrap());
    assert_eq!(
        render_sql_literal("clickhouse", &decimal).unwrap(),
        "toDecimal128('99999999999999999999.99999999', 8)"
    );
    assert_eq!(
        render_sql_literal("duckdb", &decimal).unwrap(),
        "CAST(99999999999999999999.99999999 AS DECIMAL(28, 8))"
    );
    for driver in ["postgres", "mysql", "sqlite", "mssql", "clickhouse", "duckdb"] {
        assert_eq!(render_sql_literal(driver, &Value::Float(1e-200)).unwrap(), "1e-200");
        assert_eq!(render_sql_literal(driver, &Value::Float(1e200)).unwrap(), "1e200");
    }
}

#[test]
fn dialect_specific_decimal_and_temporal_literals_stay_with_their_engines() {
    let decimal = Value::Decimal("123.4500".parse().unwrap());
    assert_eq!(
        render_sql_literal("clickhouse", &decimal).unwrap(),
        "toDecimal128('123.4500', 4)"
    );
    assert_eq!(render_sql_literal("postgres", &decimal).unwrap(), "123.4500");

    let stamp = chrono::NaiveDate::from_ymd_opt(2026, 10, 10)
        .unwrap()
        .and_hms_micro_opt(12, 34, 56, 123_400)
        .unwrap();
    assert_eq!(
        render_sql_literal("clickhouse", &Value::DateTime(stamp)).unwrap(),
        "toDateTime64('2026-10-10 12:34:56.1234', 4)"
    );
    assert_eq!(
        render_sql_literal("clickhouse", &Value::TimestampTz(stamp.and_utc())).unwrap(),
        "toDateTime64('2026-10-10 12:34:56.1234', 4, 'UTC')"
    );
    assert_eq!(
        render_sql_literal("postgres", &Value::DateTime(stamp)).unwrap(),
        "'2026-10-10 12:34:56.123400'"
    );
    assert_eq!(
        render_sql_literal("postgres", &Value::TimestampTz(stamp.and_utc())).unwrap(),
        "'2026-10-10T12:34:56.123400+00:00'"
    );
    assert_eq!(
        render_sql_literal("mssql", &Value::DateTime(stamp)).unwrap(),
        "CAST(N'2026-10-10 12:34:56.1234' AS datetime2)"
    );
}

#[test]
fn sql_server_datetime_literals_carry_at_most_seven_fractional_digits() {
    let day = chrono::NaiveDate::from_ymd_opt(2026, 10, 10).unwrap();
    for (nanos, expected) in [
        (123_456_700, "CAST(N'2026-10-10 12:34:56.1234567' AS datetime2)"),
        (3_333_333, "CAST(N'2026-10-10 12:34:56.0033333' AS datetime2)"),
        (123_456_789, "CAST(N'2026-10-10 12:34:56.1234568' AS datetime2)"),
        (999_999_999, "CAST(N'2026-10-10 12:34:57' AS datetime2)"),
    ] {
        let stamp = day.and_hms_nano_opt(12, 34, 56, nanos).unwrap();
        assert_eq!(
            render_sql_literal("mssql", &Value::DateTime(stamp)).unwrap(),
            expected,
            "{nanos}"
        );
    }
}

#[test]
fn a_mysql_empty_string_literal_survives_empty_string_is_null_everywhere() {
    assert_eq!(
        render_sql_literal("mysql", &Value::Text(String::new())).unwrap(),
        "SPACE(0)"
    );
    assert_eq!(
        render_sql_literal("postgres", &Value::Text(String::new())).unwrap(),
        "''"
    );
}

#[test]
fn a_time_literal_keeps_its_fraction_without_padding_zeros() {
    let time = |text: &str| Value::Time(text.parse().unwrap());
    for (value, expected) in [
        (time("00:00:00.5"), "'00:00:00.5'"),
        (time("13:45:30"), "'13:45:30'"),
        (time("23:59:59.999999"), "'23:59:59.999999'"),
        (time("01:02:03.000000001"), "'01:02:03.000000001'"),
    ] {
        assert_eq!(render_sql_literal("sqlite", &value).unwrap(), expected);
    }
}

#[test]
fn negative_zero_is_refused_for_sqlite_and_kept_as_a_float8_for_postgres() {
    assert_eq!(
        render_sql_literal("sqlite", &Value::Float(-0.0)),
        Err(LiteralError::Unsupported)
    );
    assert_eq!(render_sql_literal("sqlite", &Value::Float(0.0)).unwrap(), "0e0");
    assert_eq!(
        render_sql_literal("postgres", &Value::Float(-0.0)).unwrap(),
        "'-0'::float8"
    );
    assert_eq!(render_sql_literal("postgres", &Value::Float(0.0)).unwrap(), "0e0");
}

#[test]
fn sql_server_literals_preserve_unicode_and_use_numeric_booleans() {
    assert_eq!(
        render_sql_literal("mssql", &Value::Text("漢字 😀 O'Brien".into())).unwrap(),
        "N'漢字 😀 O''Brien'"
    );
    assert_eq!(render_sql_literal("mssql", &Value::Bool(true)).unwrap(), "1");
    assert_eq!(render_sql_literal("mssql", &Value::Bool(false)).unwrap(), "0");
}

#[test]
fn clickhouse_datetime64_exports_refuse_values_outside_its_nanosecond_range() {
    let below = chrono::NaiveDate::from_ymd_opt(1899, 12, 31)
        .unwrap()
        .and_hms_nano_opt(23, 59, 59, 999_999_999)
        .unwrap();
    let above = chrono::NaiveDate::from_ymd_opt(2262, 4, 11)
        .unwrap()
        .and_hms_nano_opt(23, 47, 16, 854_775_808)
        .unwrap();
    for value in [Value::DateTime(below), Value::TimestampTz(above.and_utc())] {
        assert_eq!(render_sql_literal("clickhouse", &value), Err(LiteralError::Unsupported));
    }
}

#[test]
fn clickhouse_datetime64_literal_uses_the_coarsest_exact_native_precision() {
    let wide = chrono::NaiveDate::from_ymd_opt(2299, 12, 31)
        .unwrap()
        .and_hms_opt(23, 59, 59)
        .unwrap();
    let fractional = chrono::NaiveDate::from_ymd_opt(2026, 9, 30)
        .unwrap()
        .and_hms_nano_opt(12, 34, 56, 123_456_000)
        .unwrap();
    let nanos_edge = chrono::NaiveDate::from_ymd_opt(2262, 4, 11)
        .unwrap()
        .and_hms_nano_opt(23, 47, 16, 854_775_807)
        .unwrap();
    let ten_nanos_edge = chrono::NaiveDate::from_ymd_opt(2262, 4, 11)
        .unwrap()
        .and_hms_nano_opt(23, 47, 16, 854_775_790)
        .unwrap();
    let past_nanos_edge = chrono::NaiveDate::from_ymd_opt(2262, 4, 11)
        .unwrap()
        .and_hms_nano_opt(23, 47, 16, 854_775_808)
        .unwrap();
    assert_eq!(clickhouse_datetime64_precision(wide), Some(0));
    assert!(!clickhouse_datetime64_fits_precision(wide, 10));
    assert_eq!(
        clickhouse_datetime64_literal(wide, None).as_deref(),
        Some("toDateTime64('2299-12-31 23:59:59', 0)")
    );
    assert_eq!(clickhouse_datetime64_precision(fractional), Some(6));
    assert_eq!(clickhouse_datetime64_precision(nanos_edge), Some(9));
    assert_eq!(clickhouse_datetime64_precision(ten_nanos_edge), Some(8));
    assert_eq!(clickhouse_datetime64_precision(past_nanos_edge), None);
    assert_eq!(
        clickhouse_datetime64_literal(fractional, Some("UTC")).as_deref(),
        Some("toDateTime64('2026-09-30 12:34:56.123456', 6, 'UTC')")
    );
}

#[test]
fn clickhouse_timestamp_sql_export_matches_datetime_destination_type() {
    let datetime_column = || ColumnInfo {
        data_type: "Nullable(DateTime('UTC'))".into(),
        ..column("stamp")
    };
    let stamp = chrono::DateTime::parse_from_rfc3339("2024-02-29T13:45:30Z")
        .unwrap()
        .to_utc();

    assert_eq!(
        build_insert_literal(
            "clickhouse",
            None,
            "items",
            &[datetime_column()],
            &[Value::TimestampTz(stamp)]
        )
        .unwrap(),
        "INSERT INTO `items` (`stamp`) VALUES (toDateTime('2024-02-29 13:45:30', 'UTC'));"
    );
    assert_eq!(
        build_insert_literal(
            "clickhouse",
            None,
            "items",
            &[datetime_column()],
            &[Value::DateTime(stamp.naive_utc())]
        )
        .unwrap(),
        "INSERT INTO `items` (`stamp`) VALUES ('2024-02-29 13:45:30');"
    );
    assert!(matches!(
        build_insert_literal(
            "clickhouse",
            None,
            "items",
            &[datetime_column()],
            &[Value::TimestampTz(stamp + chrono::Duration::nanoseconds(1))]
        ),
        Err(BuildSqlError::UnrepresentableValue { column }) if column == "stamp"
    ));
    assert!(matches!(
        build_insert_literal(
            "clickhouse",
            None,
            "items",
            &[datetime_column()],
            &[Value::DateTime(stamp.naive_utc() + chrono::Duration::nanoseconds(1))]
        ),
        Err(BuildSqlError::UnrepresentableValue { column }) if column == "stamp"
    ));
    let last_second = chrono::DateTime::parse_from_rfc3339("2106-02-07T06:28:15Z")
        .unwrap()
        .to_utc();
    assert_eq!(
        build_insert_literal(
            "clickhouse",
            None,
            "items",
            &[datetime_column()],
            &[Value::TimestampTz(last_second)]
        )
        .unwrap(),
        "INSERT INTO `items` (`stamp`) VALUES (toDateTime('2106-02-07 06:28:15', 'UTC'));"
    );
    for stamp in [
        chrono::DateTime::parse_from_rfc3339("1969-12-31T23:59:59Z")
            .unwrap()
            .to_utc(),
        chrono::DateTime::parse_from_rfc3339("2106-02-07T06:28:16Z")
            .unwrap()
            .to_utc(),
    ] {
        assert!(matches!(
            build_insert_literal(
                "clickhouse",
                None,
                "items",
                &[datetime_column()],
                &[Value::TimestampTz(stamp)]
            ),
            Err(BuildSqlError::UnrepresentableValue { column }) if column == "stamp"
        ));
    }
}

#[test]
fn clickhouse_nested_json_export_requires_native_type_metadata() {
    assert_eq!(
        render_sql_literal(
            "clickhouse",
            &Value::Json(Box::new(serde_json::json!(["18446744073709551616", null])))
        ),
        Err(LiteralError::Unsupported)
    );
    assert_eq!(
        render_sql_literal("postgres", &Value::Json(Box::new(serde_json::json!({"a": 1})))).unwrap(),
        "'{\"a\":1}'"
    );
}

#[test]
fn insert_export_refuses_values_it_cannot_represent() {
    for value in [Value::Undecodable("NUMERIC".into()), Value::Float(f64::NAN)] {
        let error = build_insert_literal("postgres", None, "items", &[column("value")], &[value])
            .expect_err("export must not turn a value into SQL NULL");
        assert!(matches!(error, BuildSqlError::UnrepresentableValue { column } if column == "value"));
    }
}

#[test]
fn unrepresentable_values_return_errors_without_sql() {
    for driver in ["postgres", "mysql", "sqlite", "mssql", "clickhouse", "duckdb"] {
        assert_eq!(
            render_sql_literal(driver, &Value::Undecodable("*/; DROP TABLE t; --".into())),
            Err(LiteralError::Undecodable)
        );
        for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                render_sql_literal(driver, &Value::Float(number)),
                Err(LiteralError::NonFinite)
            );
        }
    }
    assert_eq!(
        render_sql_literal("redis", &Value::Int(1)),
        Err(LiteralError::Unsupported)
    );
}

/// The exact shape that escaped a MySQL literal: the trailing
/// backslash consumed the closing quote, so `OR 1=1` parsed as SQL
/// rather than as data. Verified against MySQL 8.1, which evaluated
/// the unescaped form as the expression `'x\'' OR 1=1` and returned 1.
const BREAKOUT: &str = "x\\' OR 1=1 -- ";

#[test]
fn a_backslash_is_escaped_only_where_the_engine_treats_it_as_an_escape() {
    assert_eq!(
        render_sql_literal("mysql", &Value::Text(BREAKOUT.into())).unwrap(),
        "_utf8mb4 X'785c27204f5220313d31202d2d20'"
    );
    assert_eq!(
        render_sql_literal("mysql", &Value::Text("nul\0".into())).unwrap(),
        "_utf8mb4 X'6e756c00'"
    );
    assert_eq!(
        render_sql_literal("mysql", &Value::Text("it's".into())).unwrap(),
        "'it''s'"
    );
    assert_eq!(
        render_sql_literal("clickhouse", &Value::Text(BREAKOUT.into())).unwrap(),
        "'x\\\\'' OR 1=1 -- '"
    );
    assert_eq!(
        render_sql_literal("postgres", &Value::Text(BREAKOUT.into())).unwrap(),
        "E'x\\\\'' OR 1=1 -- '",
        "PostgreSQL must use an explicit escape string"
    );
    assert_eq!(
        render_sql_literal("sqlite", &Value::Text(BREAKOUT.into())).unwrap(),
        "'x\\'' OR 1=1 -- '",
        "SQLite must keep a backslash literal"
    );
}

#[test]
fn a_rendered_literal_decodes_back_to_the_value_and_ends_where_it_should() {
    let awkward = [
        BREAKOUT,
        "ends with a backslash \\",
        "'",
        "''",
        "\\",
        "\\\\",
        "a'b\\c",
        "'; DROP TABLE users; --",
        "\\'; DROP TABLE users; --",
        "plain",
        "",
        "multi\nline",
        "unicode \u{2028} and emoji \u{1f600}",
    ];
    for driver_id in ["postgres", "mysql", "sqlite", "mssql", "clickhouse"] {
        for text in awkward {
            let rendered = render_sql_literal(driver_id, &Value::Text(text.into())).unwrap();
            let (decoded, consumed) = decode_literal(driver_id, &rendered)
                .unwrap_or_else(|| panic!("{driver_id} produced an unterminated literal for {text:?}: {rendered}"));
            assert_eq!(decoded, text, "{driver_id} changed the value: {rendered}");
            assert_eq!(
                consumed,
                rendered.chars().count(),
                "{driver_id} let {text:?} close its literal early, leaving SQL behind: {rendered}"
            );
        }
    }
}

/// Decode a rendered literal the way the engine would, returning the
/// text and how much of the input the literal consumed. A literal
/// that ends before the end of the rendered string is a break-out:
/// whatever follows would be parsed as SQL.
fn decode_literal(driver_id: &str, rendered: &str) -> Option<(String, usize)> {
    if driver_id == "mysql" && rendered == "SPACE(0)" {
        return Some((String::new(), rendered.chars().count()));
    }
    if let Some(digits) = rendered
        .strip_prefix("_utf8mb4 X'")
        .and_then(|rest| rest.strip_suffix('\''))
        && driver_id == "mysql"
    {
        let bytes = (0..digits.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        return Some((String::from_utf8(bytes).ok()?, rendered.chars().count()));
    }
    let postgres_escape_string = driver_id == "postgres" && rendered.starts_with("E'");
    let backslash_escapes = matches!(driver_id, "mysql" | "clickhouse") || postgres_escape_string;
    let characters: Vec<char> = rendered.chars().collect();
    let prefix = usize::from(driver_id == "mssql" || postgres_escape_string);
    if characters.get(prefix) != Some(&'\'') {
        return None;
    }
    let mut decoded = String::new();
    let mut index = prefix + 1;
    while index < characters.len() {
        match characters[index] {
            '\\' if backslash_escapes => {
                decoded.push(*characters.get(index + 1)?);
                index += 2;
            }
            '\'' if characters.get(index + 1) == Some(&'\'') => {
                decoded.push('\'');
                index += 2;
            }
            '\'' => return Some((decoded, index + 1)),
            other => {
                decoded.push(other);
                index += 1;
            }
        }
    }
    None
}

#[test]
fn an_insert_leaves_out_a_generated_column_the_engine_would_reject() {
    let columns = vec![column("id"), generated("total"), column("note")];
    let row = vec![Value::Int(1), Value::Int(99), Value::Text("hi".into())];
    let sql = build_insert_literal("postgres", None, "t", &columns, &row).expect("build the insert");
    assert_eq!(sql, "INSERT INTO \"t\" (\"id\", \"note\") VALUES (1, 'hi');");
    assert!(!sql.contains("total"));
    assert!(!sql.contains("99"));
}

#[test]
fn copied_insert_uses_the_engine_identity_default() {
    let mut id = column("id");
    id.is_auto_increment = true;
    id.primary_key = true;
    let columns = vec![id, column("note")];
    let row = vec![Value::Int(7), Value::Text("hi".into())];
    assert_eq!(
        build_insert_literal("mysql", None, "t", &columns, &row).unwrap(),
        "INSERT INTO `t` (`id`, `note`) VALUES (7, 'hi');"
    );
    assert_eq!(
        build_insert_literal("postgres", None, "t", &columns, &row).unwrap(),
        "INSERT INTO \"t\" (\"note\") VALUES ('hi');"
    );
    assert_eq!(
        build_insert_literal("mssql", None, "t", &columns, &row).unwrap(),
        "INSERT INTO [t] ([note]) VALUES (N'hi');"
    );
}

#[test]
fn copied_insert_uses_default_values_when_no_column_can_be_written() {
    let mut id = column("id");
    id.is_auto_increment = true;
    let columns = vec![id, generated("computed")];
    let row = vec![Value::Int(7), Value::Int(14)];
    assert_eq!(
        build_insert_literal("postgres", Some("public"), "t", &columns, &row).unwrap(),
        "INSERT INTO \"public\".\"t\" DEFAULT VALUES;"
    );
    assert_eq!(
        build_insert_literal("mssql", Some("dbo"), "t", &columns, &row).unwrap(),
        "INSERT INTO [dbo].[t] DEFAULT VALUES;"
    );
}

#[test]
fn mysql_insert_literals_preserve_empty_text_under_empty_string_is_null_mode() {
    let columns = vec![column("enum_value"), column("set_value"), column("note")];
    let row = vec![
        Value::Text(String::new()),
        Value::Text(String::new()),
        Value::Text(String::new()),
    ];

    let sql = build_insert_literal("mysql", None, "t", &columns, &row).expect("build the insert");

    assert_eq!(
        sql,
        "INSERT INTO `t` (`enum_value`, `set_value`, `note`) VALUES (SPACE(0), SPACE(0), SPACE(0));"
    );
}

#[test]
fn an_insert_qualifies_with_the_schema_and_quotes_per_dialect() {
    let columns = vec![column("a")];
    let row = vec![Value::Int(1)];
    assert_eq!(
        build_insert_literal("postgres", Some("public"), "t", &columns, &row).expect("postgres"),
        "INSERT INTO \"public\".\"t\" (\"a\") VALUES (1);"
    );
    assert_eq!(
        build_insert_literal("mssql", Some("dbo"), "t", &columns, &row).expect("mssql"),
        "INSERT INTO [dbo].[t] ([a]) VALUES (1);"
    );
}

#[test]
fn a_row_that_does_not_match_the_columns_is_refused_rather_than_rendered() {
    let columns = vec![column("a"), column("b")];
    let row = vec![Value::Int(1)];
    let error =
        build_insert_literal("postgres", None, "t", &columns, &row).expect_err("a mismatched row must not produce SQL");
    assert!(matches!(error, BuildSqlError::LengthMismatch { expected: 2, got: 1 }));
}

#[test]
fn mysql_still_refuses_a_row_of_only_generated_columns() {
    let columns = vec![generated("a")];
    let row = vec![Value::Int(1)];
    let error = build_insert_literal("mysql", None, "t", &columns, &row).expect_err("nothing to insert");
    assert!(matches!(error, BuildSqlError::NothingToUpdate));
}

#[test]
fn scalar_values_render_without_quotes_and_null_stays_a_keyword() {
    assert_eq!(render_sql_literal("postgres", &Value::Null).unwrap(), "NULL");
    assert_eq!(render_sql_literal("postgres", &Value::Bool(true)).unwrap(), "true");
    assert_eq!(render_sql_literal("postgres", &Value::Int(-3)).unwrap(), "-3");
    assert_eq!(render_sql_literal("postgres", &Value::Float(1.5)).unwrap(), "1.5e0");
}

#[test]
fn a_quote_inside_a_value_is_doubled_for_every_dialect() {
    for driver_id in ["postgres", "mysql", "sqlite", "mssql", "clickhouse"] {
        assert_eq!(
            render_sql_literal(driver_id, &Value::Text("O'Brien".into())).unwrap(),
            if driver_id == "mssql" {
                "N'O''Brien'"
            } else {
                "'O''Brien'"
            },
            "{driver_id}"
        );
    }
}

#[test]
fn binary_literals_preserve_empty_and_arbitrary_bytes() {
    for (driver, expected, empty) in [
        ("postgres", "decode('00275cff', 'hex')", "decode('', 'hex')"),
        ("mysql", "X'00275cff'", "X''"),
        ("sqlite", "X'00275cff'", "X''"),
        ("mssql", "0x00275cff", "0x"),
        ("clickhouse", "unhex('00275cff')", "unhex('')"),
        ("duckdb", "from_hex('00275cff')", "from_hex('')"),
    ] {
        assert_eq!(
            render_sql_literal(driver, &Value::Bytes(vec![0, 39, 92, 255])).unwrap(),
            expected
        );
        assert_eq!(render_sql_literal(driver, &Value::Bytes(vec![])).unwrap(), empty);
    }
}

#[test]
fn copied_upsert_preserves_an_identity_and_targets_the_whole_primary_key() {
    let mut id = column("id");
    id.primary_key = true;
    id.is_auto_increment = true;
    let mut tenant = column("tenant");
    tenant.primary_key = true;
    let mut generated = column("generated");
    generated.is_generated = true;
    let columns = [id, tenant, column("name"), generated];
    let row = [
        Value::Int(7),
        Value::Int(2),
        Value::Text("O'Brien".into()),
        Value::Int(42),
    ];
    let sql = build_upsert_literal("postgres", Some("public"), "excluded", &columns, &row).unwrap();
    assert_eq!(
        sql,
        concat!(
            r#"INSERT INTO "public"."excluded" AS "bookie_target" ("id", "tenant", "name")"#,
            " OVERRIDING SYSTEM VALUE VALUES (7, 2, 'O''Brien')",
            r#" ON CONFLICT ("id", "tenant") DO UPDATE SET "name" = excluded."name";"#,
        )
    );
}

#[test]
fn copied_upsert_aliases_a_table_whose_name_is_excluded_in_any_case_on_sqlite_only() {
    let mut id = column("id");
    id.primary_key = true;
    let columns = [id, column("name")];
    let row = [Value::Int(1), Value::Text("b".into())];
    for table in ["excluded", "Excluded", "EXCLUDED"] {
        let sql = build_upsert_literal("sqlite", None, table, &columns, &row).unwrap();
        assert!(
            sql.contains(&format!(r#"INSERT INTO "{table}" AS "bookie_target" "#)),
            "{sql}"
        );
    }
    let sql = build_upsert_literal("postgres", None, "Excluded", &columns, &row).unwrap();
    assert!(!sql.contains("bookie_target"), "{sql}");
}

#[test]
fn copied_upsert_refuses_unusable_keys_and_updating_other_identity_columns() {
    let mut id = column("id");
    id.primary_key = true;
    let row = [Value::Int(1)];
    assert!(matches!(
        build_upsert_literal("mysql", None, "t", std::slice::from_ref(&id), &row),
        Err(UpsertLiteralError::UnsupportedDriver)
    ));
    assert!(matches!(
        build_upsert_literal("sqlite", None, "t", std::slice::from_ref(&id), &[Value::Null]),
        Err(UpsertLiteralError::Build(BuildSqlError::UnrepresentableValue { .. }))
    ));
    assert_eq!(
        build_upsert_literal("sqlite", None, "t", std::slice::from_ref(&id), &row).unwrap(),
        r#"INSERT INTO "t" ("id") VALUES (1) ON CONFLICT ("id") DO NOTHING;"#
    );
    let mut other = column("other_id");
    other.is_auto_increment = true;
    assert!(matches!(
        build_upsert_literal("postgres", None, "t", &[id, other], &[Value::Int(1), Value::Int(2)]),
        Err(UpsertLiteralError::UnsupportedColumn(_))
    ));
}

#[test]
fn copied_upsert_refuses_a_generated_key_and_skips_generated_columns_on_sqlite() {
    let mut generated_key = generated("id");
    generated_key.primary_key = true;
    assert!(matches!(
        build_upsert_literal("sqlite", None, "t", &[generated_key], &[Value::Int(1)]),
        Err(UpsertLiteralError::UnsupportedColumn(name)) if name == "id"
    ));
    let mut id = column("id");
    id.primary_key = true;
    let columns = [id.clone(), column("note"), generated("total")];
    let row = [Value::Int(1), Value::Text("x".into()), Value::Int(9)];
    assert_eq!(
        build_upsert_literal("sqlite", None, "t", &columns, &row).unwrap(),
        r#"INSERT INTO "t" ("id", "note") VALUES (1, 'x') ON CONFLICT ("id") DO UPDATE SET "note" = excluded."note";"#
    );
    assert_eq!(
        build_upsert_literal("postgres", None, "t", std::slice::from_ref(&id), &[Value::Int(1)]).unwrap(),
        r#"INSERT INTO "t" ("id") VALUES (1) ON CONFLICT ("id") DO NOTHING;"#
    );
}

#[test]
fn copied_update_and_delete_find_the_row_by_primary_key() {
    let mut id = column("id");
    id.primary_key = true;
    let columns = vec![id, column("note"), generated("total")];
    let row = vec![Value::Int(7), Value::Text("it's".into()), Value::Int(9)];
    assert_eq!(
        build_update_literal("postgres", Some("public"), "t", &columns, &row).unwrap(),
        "UPDATE \"public\".\"t\" SET \"note\" = 'it''s' WHERE \"id\" = 7;"
    );
    assert_eq!(
        build_delete_literal("mysql", None, "t", &columns, &row).unwrap(),
        "DELETE FROM `t` WHERE `id` = 7;"
    );
}

#[test]
fn a_copied_where_names_the_row_by_its_whole_primary_key_without_a_terminator() {
    let mut tenant = column("tenant");
    tenant.primary_key = true;
    let mut id = column("id");
    id.primary_key = true;
    let columns = vec![tenant, id, column("note")];
    let row = vec![Value::Text("a'b".into()), Value::Int(7), Value::Null];
    assert_eq!(
        RowStatement::Where
            .build("postgres", Some("public"), "t", &columns, &row)
            .unwrap(),
        "\"tenant\" = 'a''b' AND \"id\" = 7"
    );
    assert!(matches!(
        RowStatement::Where.build("postgres", None, "t", &[column("id")], &[Value::Int(1)]),
        Err(BuildSqlError::NoPrimaryKey)
    ));
}

#[test]
fn copying_several_rows_gives_one_statement_per_line_and_refuses_the_whole_copy_on_one_bad_row() {
    let mut id = column("id");
    id.primary_key = true;
    let columns = vec![id, column("note")];
    let rows = vec![
        vec![Value::Int(1), Value::Text("a".into())],
        vec![Value::Int(2), Value::Null],
    ];
    assert_eq!(
        RowStatement::Update
            .build_all("sqlite", None, "t", &columns, &rows)
            .unwrap(),
        "UPDATE \"t\" SET \"note\" = 'a' WHERE \"id\" = 1;\nUPDATE \"t\" SET \"note\" = NULL WHERE \"id\" = 2;"
    );
    assert_eq!(
        RowStatement::Where
            .build_all("sqlite", None, "t", &columns, &rows)
            .unwrap(),
        "(\"id\" = 1)\nOR (\"id\" = 2)"
    );
    let bad = vec![rows[0].clone(), vec![Value::Null, Value::Null]];
    assert!(matches!(
        RowStatement::Update.build_all("sqlite", None, "t", &columns, &bad),
        Err(BuildSqlError::UnrepresentableValue { .. })
    ));
}

#[test]
fn copied_update_and_delete_refuse_rows_without_a_usable_key() {
    let columns = vec![column("id"), column("note")];
    let row = vec![Value::Int(7), Value::Text("x".into())];
    assert!(matches!(
        build_delete_literal("postgres", None, "t", &columns, &row),
        Err(BuildSqlError::NoPrimaryKey)
    ));
    let mut keyed = columns.clone();
    keyed[0].primary_key = true;
    let null_key = vec![Value::Null, Value::Text("x".into())];
    assert!(matches!(
        build_update_literal("postgres", None, "t", &keyed, &null_key),
        Err(BuildSqlError::UnrepresentableValue { .. })
    ));
    let only_key = vec![keyed[0].clone()];
    assert!(matches!(
        build_update_literal("postgres", None, "t", &only_key, &[Value::Int(1)]),
        Err(BuildSqlError::NothingToUpdate)
    ));
}

#[test]
fn a_sqlite_text_literal_with_a_nul_byte_is_a_hex_cast() {
    assert_eq!(
        render_sql_literal("sqlite", &Value::Text("a\0b".into())).unwrap(),
        "CAST(X'610062' AS TEXT)"
    );
    assert_eq!(render_sql_literal("sqlite", &Value::Text("ab".into())).unwrap(), "'ab'");
}

#[test]
fn invalid_utf8_sqlite_text_literals_keep_the_text_storage_class() {
    assert_eq!(
        render_sql_literal("sqlite", &Value::TextBytes(vec![0xff, 0x00])).unwrap(),
        "CAST(X'ff00' AS TEXT)"
    );
    assert!(render_sql_literal("postgres", &Value::TextBytes(vec![0xff])).is_err());
}
