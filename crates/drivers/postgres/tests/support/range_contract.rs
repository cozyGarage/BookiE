#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::{Connection, QueryResult, Value};

use crate::{connect, start_pg};

#[derive(Clone, Copy)]
struct RangeCase {
    kind: &'static str,
    target: &'static str,
    sibling: &'static str,
    empty: &'static str,
    text: &'static str,
    json: &'static str,
    wire: Option<&'static str>,
    decodes: bool,
    exports: bool,
}

const ARRAY_CASE: RangeCase = RangeCase {
    kind: "",
    target: "",
    sibling: "",
    empty: "",
    text: "",
    json: "",
    wire: None,
    decodes: false,
    exports: false,
};

const SCALAR_CASE: RangeCase = RangeCase {
    empty: "'empty'",
    ..ARRAY_CASE
};

const RANGE_CASES: &[RangeCase] = &[
    RangeCase {
        kind: "custom_range_array_contract.int_range[]",
        target: "ARRAY['[1,5)'::custom_range_array_contract.int_range, \
            '(10,20]'::custom_range_array_contract.int_range, 'empty'::custom_range_array_contract.int_range, NULL]",
        sibling: "ARRAY['[30,40)'::custom_range_array_contract.int_range]",
        empty: "ARRAY[]::custom_range_array_contract.int_range[]",
        text: r#"{"[1,5)","(10,20]",empty,NULL}"#,
        json: r#"["[1,5)","(10,20]","empty",null]"#,
        exports: true,
        ..ARRAY_CASE
    },
    RangeCase {
        kind: "custom_range_scalar_contract.int_range",
        target: "'[1,5)'",
        sibling: "'(10,20]'",
        text: "[1,5)",
        json: r#""[1,5)""#,
        wire: Some("0200000004000000010000000400000005"),
        ..SCALAR_CASE
    },
    RangeCase {
        kind: "int4range[]",
        target: "ARRAY[int4range(1, 4), int4range(8, NULL, '(]'), 'empty'::int4range, NULL]",
        sibling: "ARRAY[int4range(20, 25)]",
        empty: "ARRAY[]::int4range[]",
        text: r#"{"[1,4)","[9,)",empty,NULL}"#,
        json: r#"["[1,4)","[9,)","empty",null]"#,
        ..ARRAY_CASE
    },
    RangeCase {
        kind: "int8range[]",
        target: "ARRAY[int8range(1, 4000000000), int8range(9, NULL), 'empty'::int8range, NULL]",
        sibling: "ARRAY[int8range(20, 25)]",
        empty: "ARRAY[]::int8range[]",
        text: r#"{"[1,4000000000)","[9,)",empty,NULL}"#,
        json: r#"["[1,4000000000)","[9,)","empty",null]"#,
        ..ARRAY_CASE
    },
    RangeCase {
        kind: "numrange[]",
        target: "ARRAY[numrange(1.25, 4.5), numrange(9, NULL), 'empty'::numrange, NULL]",
        sibling: "ARRAY[numrange(20, 25)]",
        empty: "ARRAY[]::numrange[]",
        text: r#"{"[1.25,4.5)","[9,)",empty,NULL}"#,
        json: r#"["[1.25,4.5)","[9,)","empty",null]"#,
        ..ARRAY_CASE
    },
    RangeCase {
        kind: "daterange[]",
        target: "ARRAY[daterange('2024-01-01', '2024-01-03'), daterange('2024-04-01', NULL, '(]'), \
            'empty'::daterange, NULL]",
        sibling: "ARRAY[daterange('2024-05-01', '2024-05-03')]",
        empty: "ARRAY[]::daterange[]",
        text: r#"{"[2024-01-01,2024-01-03)","[2024-04-02,)",empty,NULL}"#,
        json: r#"["[2024-01-01,2024-01-03)","[2024-04-02,)","empty",null]"#,
        ..ARRAY_CASE
    },
    RangeCase {
        kind: "tsrange[]",
        target: "ARRAY[tsrange('2024-01-01', '2024-01-02'), tsrange('2024-03-01', NULL), 'empty'::tsrange, NULL]",
        sibling: "ARRAY[tsrange('2024-05-01', '2024-05-03')]",
        empty: "ARRAY[]::tsrange[]",
        text: r#"{"[\"2024-01-01 00:00:00\",\"2024-01-02 00:00:00\")","[\"2024-03-01 00:00:00\",)",empty,NULL}"#,
        json: r#"["[\"2024-01-01 00:00:00\",\"2024-01-02 00:00:00\")","[\"2024-03-01 00:00:00\",)","empty",null]"#,
        ..ARRAY_CASE
    },
    RangeCase {
        kind: "tstzrange[]",
        target: "ARRAY[tstzrange('2024-01-01 00:00:00+00', '2024-01-02 00:00:00+00'), \
            tstzrange('2024-03-01 00:00:00+00', NULL), 'empty'::tstzrange, NULL]",
        sibling: "ARRAY[tstzrange('2024-05-01 00:00:00+00', '2024-05-03 00:00:00+00')]",
        empty: "ARRAY[]::tstzrange[]",
        text: r#"{"[\"2024-01-01 00:00:00+00\",\"2024-01-02 00:00:00+00\")","[\"2024-03-01 00:00:00+00\",)",empty,NULL}"#,
        json: r#"["[\"2024-01-01 00:00:00+00\",\"2024-01-02 00:00:00+00\")","[\"2024-03-01 00:00:00+00\",)","empty",null]"#,
        ..ARRAY_CASE
    },
    RangeCase {
        kind: "int4range",
        target: "int4range(1, 4)",
        sibling: "int4range(20, 25)",
        text: "[1,4)",
        json: r#""[1,4)""#,
        decodes: true,
        ..SCALAR_CASE
    },
    RangeCase {
        kind: "int8range",
        target: "int8range(1, 4000000000)",
        sibling: "int8range(20, 25)",
        text: "[1,4000000000)",
        json: r#""[1,4000000000)""#,
        decodes: true,
        ..SCALAR_CASE
    },
    RangeCase {
        kind: "numrange",
        target: "numrange(1.25, 4.5)",
        sibling: "numrange(20, 25)",
        text: "[1.25,4.5)",
        json: r#""[1.25,4.5)""#,
        ..SCALAR_CASE
    },
    RangeCase {
        kind: "daterange",
        target: "daterange('2024-01-01', '2024-01-03')",
        sibling: "daterange('2024-05-01', '2024-05-03')",
        text: "[2024-01-01,2024-01-03)",
        json: r#""[2024-01-01,2024-01-03)""#,
        ..SCALAR_CASE
    },
    RangeCase {
        kind: "tsrange",
        target: "tsrange('2024-01-01 00:00', '2024-01-02 00:00')",
        sibling: "tsrange('2024-05-01', '2024-05-03')",
        text: r#"["2024-01-01 00:00:00","2024-01-02 00:00:00")"#,
        json: r#""[\"2024-01-01 00:00:00\",\"2024-01-02 00:00:00\")""#,
        ..SCALAR_CASE
    },
    RangeCase {
        kind: "tstzrange",
        target: "tstzrange('2024-01-01 00:00+00', '2024-01-02 00:00+00')",
        sibling: "tstzrange('2024-05-01+00', '2024-05-03+00')",
        text: r#"["2024-01-01 00:00:00+00","2024-01-02 00:00:00+00")"#,
        json: r#""[\"2024-01-01 00:00:00+00\",\"2024-01-02 00:00:00+00\")""#,
        ..SCALAR_CASE
    },
];

impl RangeCase {
    fn is_array(&self) -> bool {
        self.kind.ends_with("[]")
    }

    fn table(&self) -> String {
        format!("range_{}", self.kind.replace(['.', '[', ']'], "_"))
    }

    fn assert_refused_decode(&self, value: &Value, row: &str) {
        assert!(
            matches!(value, Value::Undecodable(name) if name.eq_ignore_ascii_case(self.kind)),
            "{} {row} must be visibly undecodable: {value:?}",
            self.kind
        );
    }
}

async fn create_range_rows(connection: &dyn Connection, case: &RangeCase) {
    let (table, kind) = (case.table(), case.kind);
    connection
        .execute(&format!(
            "CREATE TABLE {table} (id integer PRIMARY KEY, value {kind}, sibling text NOT NULL)"
        ))
        .await
        .unwrap();
    connection
        .execute(&format!(
            "INSERT INTO {table} VALUES (1, {}, 'target'), (2, {}, 'sibling'), (3, {}, 'empty'), (4, NULL, 'SQL NULL')",
            case.target, case.sibling, case.empty
        ))
        .await
        .unwrap();
}

async fn assert_empty_and_null_rows(connection: &dyn Connection, case: &RangeCase) {
    let table = case.table();
    let empty_check = if case.is_array() {
        "cardinality(value) = 0"
    } else {
        "isempty(value)"
    };
    let empty = connection
        .query(&format!("SELECT value, {empty_check} FROM {table} WHERE id = 3"))
        .await
        .unwrap();
    if case.decodes {
        assert_eq!(empty.rows[0][0], Value::Text("empty".into()), "{}", case.kind);
    } else {
        case.assert_refused_decode(&empty.rows[0][0], "empty value");
    }
    assert_eq!(empty.rows[0][1], Value::Bool(true), "{}: empty", case.kind);
    let null = connection
        .query(&format!("SELECT value, value IS NULL FROM {table} WHERE id = 4"))
        .await
        .unwrap();
    assert_eq!(
        null.rows[0][..],
        [Value::Null, Value::Bool(true)],
        "{}: SQL NULL",
        case.kind
    );
}

async fn assert_range_case(connection: &dyn Connection, case: &RangeCase) {
    let (table, kind) = (case.table(), case.kind);
    create_range_rows(connection, case).await;
    let (json, send) = if case.is_array() {
        ("array_to_json", "array_send")
    } else {
        ("to_json", "range_send")
    };
    let snapshot_sql = format!(
        "SELECT id, value::text, {json}(value)::text, encode({send}(value), 'hex'), sibling FROM {table} ORDER BY id"
    );
    let before = connection.query(&snapshot_sql).await.unwrap();
    assert_eq!(before.rows.len(), 4, "{kind}");
    assert_eq!(before.rows[0][1], Value::Text(case.text.into()), "{kind}: native text");
    assert_eq!(before.rows[0][2], Value::Text(case.json.into()), "{kind}: native JSON");
    let Value::Text(wire) = &before.rows[0][3] else {
        panic!("{kind}: native wire oracle: {:?}", before.rows[0][3]);
    };
    assert!(!wire.is_empty() && wire.len() % 2 == 0 && wire.bytes().all(|byte| byte.is_ascii_hexdigit()));
    if let Some(expected) = case.wire {
        assert_eq!(wire, expected, "{kind}: native wire");
    }
    assert_eq!(before.rows[1][4], Value::Text("sibling".into()));

    let source = connection
        .query(&format!(
            "SELECT value, pg_typeof(value)::text FROM {table} WHERE id = 1"
        ))
        .await
        .unwrap();
    assert_eq!(source.rows[0][1], Value::Text(kind.into()), "{kind}: pg_typeof");
    assert_empty_and_null_rows(connection, case).await;
    let value = source.rows[0][0].clone();
    if case.decodes {
        assert_eq!(value, Value::Text(case.text.into()), "{kind} reads as the server text");
        connection
            .execute_params(
                &format!("UPDATE {table} SET value = $1::text::pg_catalog.{kind} WHERE id = 1"),
                &[value],
            )
            .await
            .unwrap();
    } else {
        case.assert_refused_decode(&value, "target value");
        if case.exports {
            assert_undecodable_exports(&source, &value);
        }
        assert!(
            bookie_core::sql_literal::render_sql_literal("postgres", &value).is_err(),
            "{kind}"
        );
        let bound = connection.query_params("SELECT $1", std::slice::from_ref(&value)).await;
        assert!(bound.is_err(), "{kind} parameter must be refused");
        let update = connection
            .execute_params(&format!("UPDATE {table} SET value = $1 WHERE id = 1"), &[value])
            .await;
        assert!(update.is_err(), "{kind} update must be refused");
    }
    let after = connection.query(&snapshot_sql).await.unwrap();
    assert_eq!(after.rows, before.rows, "{kind} changed stored rows");
}

fn assert_undecodable_exports(source: &QueryResult, refusal: &Value) {
    use bookie_core::export::ResultFormat;
    let Value::Undecodable(type_name) = refusal else {
        panic!("{refusal:?}");
    };
    let marker = format!("<undecodable {type_name}>");
    let escaped = marker.replace('<', "&lt;").replace('>', "&gt;");
    let json = bookie_core::export::render_json(&source.columns, &source.rows);
    assert!(json.contains(&marker), "JSON render: {json}");
    let csv = bookie_core::export::render_csv(&source.columns, &source.rows, &Default::default());
    assert!(csv.contains(&marker), "CSV render: {csv}");
    let result = QueryResult {
        columns: vec![source.columns[0].clone()],
        rows: vec![vec![refusal.clone()]].into(),
        truncated: false,
    };
    let directory = tempfile::tempdir().unwrap();
    let markdown = escaped
        .replace('_', "&#95;")
        .replace('[', "&#91;")
        .replace(']', "&#93;");
    for (format, expected) in [
        (ResultFormat::Json, &marker),
        (ResultFormat::Csv, &marker),
        (ResultFormat::Markdown, &markdown),
        (ResultFormat::Html, &escaped),
        (ResultFormat::Xml, &escaped),
    ] {
        let path = directory.path().join(format!("{format:?}"));
        let output = crate::result_files::export_text(&result, &path, format);
        assert!(output.contains(expected.as_str()), "{format:?} export: {output}");
    }
    let xlsx = crate::result_files::export_xlsx(&result, &directory.path().join("range-array.xlsx"));
    assert!(xlsx.strings.contains(&escaped), "XLSX export: {}", xlsx.strings);

    let sql_path = directory.path().join("range-array.sql");
    std::fs::write(&sql_path, b"keep existing export").unwrap();
    let csv_options = bookie_core::export::CsvOptions::default();
    let export = bookie_core::export::ResultExport {
        format: ResultFormat::Sql,
        csv: &csv_options,
        sql: Some(bookie_core::export::SqlTarget {
            driver_id: "postgres",
            schema: Some("custom_range_array_contract"),
            table: "rows",
        }),
    };
    let error = bookie_core::export::write_result_file(&sql_path, &result, &export, || false, |_| {}).unwrap_err();
    assert!(
        error.to_string().contains("cannot be represented in a SQL statement"),
        "{error}"
    );
    assert_eq!(std::fs::read(sql_path).unwrap(), b"keep existing export");
}

#[tokio::test]
#[ignore = "requires docker"]
async fn value_contract_range_values_refuse_lossy_writes_and_preserve_rows() {
    let (_container, options) = start_pg().await;
    let connection = connect(options).await;
    for statement in [
        "SET TIME ZONE 'UTC'",
        "SET DateStyle TO ISO, YMD",
        "CREATE SCHEMA custom_range_array_contract",
        "CREATE TYPE custom_range_array_contract.int_range AS RANGE (subtype = integer)",
        "CREATE SCHEMA custom_range_scalar_contract",
        "CREATE TYPE custom_range_scalar_contract.int_range AS RANGE (subtype = integer)",
    ] {
        connection.execute(statement).await.unwrap();
    }
    for case in RANGE_CASES {
        assert_range_case(connection.as_ref(), case).await;
    }
}
