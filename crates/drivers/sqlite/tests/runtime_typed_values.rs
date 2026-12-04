#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::sql_dialect::build_optimistic_keyed_update;
use bookie_core::{ColumnInfo, ConnectOptions, DatabaseDriver, Value};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use drivers_sqlite::SqliteDriver;

fn memory_options() -> ConnectOptions {
    ConnectOptions {
        database: ":memory:".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn declared_boolean_and_temporal_values_keep_their_core_types() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    connection
        .execute(
            "CREATE TABLE typed_values (\
                 id INTEGER PRIMARY KEY, enabled BOOLEAN, day DATE, clock TIME, \
                 moment DATETIME, legacy_moment TIMESTAMP\
             )",
        )
        .await
        .unwrap();
    connection
        .execute(
            "INSERT INTO typed_values VALUES \
             (1, 1, '2026-10-08', '12:34:56.123456', \
              '2026-10-08 12:34:56.123456', '2026-10-08 12:34:56.123456'), \
             (2, 0, '2026-10-08', '12:34:56.123456', \
              '2026-10-08 12:34:56.123456', '2026-10-08 12:34:56.123456'), \
             (3, NULL, NULL, NULL, NULL, NULL)",
        )
        .await
        .unwrap();

    let result = connection
        .query(
            "SELECT id, enabled, typeof(enabled), day, typeof(day), \
                    clock, typeof(clock), moment, typeof(moment), \
                    legacy_moment, typeof(legacy_moment) \
             FROM typed_values ORDER BY id",
        )
        .await
        .unwrap();
    let date = NaiveDate::from_ymd_opt(2026, 10, 8).unwrap();
    let time = NaiveTime::from_hms_micro_opt(12, 34, 56, 123_456).unwrap();
    let datetime = NaiveDateTime::new(date, time);
    assert_eq!(
        result.rows,
        vec![
            vec![
                Value::Int(1),
                Value::Bool(true),
                Value::Text("integer".into()),
                Value::Date(date),
                Value::Text("text".into()),
                Value::Time(time),
                Value::Text("text".into()),
                Value::DateTime(datetime),
                Value::Text("text".into()),
                Value::DateTime(datetime),
                Value::Text("text".into()),
            ],
            vec![
                Value::Int(2),
                Value::Bool(false),
                Value::Text("integer".into()),
                Value::Date(date),
                Value::Text("text".into()),
                Value::Time(time),
                Value::Text("text".into()),
                Value::DateTime(datetime),
                Value::Text("text".into()),
                Value::DateTime(datetime),
                Value::Text("text".into()),
            ],
            vec![
                Value::Int(3),
                Value::Null,
                Value::Text("null".into()),
                Value::Null,
                Value::Text("null".into()),
                Value::Null,
                Value::Text("null".into()),
                Value::Null,
                Value::Text("null".into()),
                Value::Null,
                Value::Text("null".into()),
            ],
        ]
    );
}

#[tokio::test]
async fn a_declared_boolean_keeps_integers_other_than_zero_and_one_exact() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    connection
        .execute("CREATE TABLE flags (id INTEGER PRIMARY KEY, enabled BOOLEAN)")
        .await
        .unwrap();
    connection
        .execute("INSERT INTO flags VALUES (1, 0), (2, 1), (3, 2), (4, -1), (5, 9223372036854775807)")
        .await
        .unwrap();

    let result = connection.query("SELECT enabled FROM flags ORDER BY id").await.unwrap();

    assert_eq!(
        result.rows,
        vec![
            vec![Value::Bool(false)],
            vec![Value::Bool(true)],
            vec![Value::Int(2)],
            vec![Value::Int(-1)],
            vec![Value::Int(i64::MAX)],
        ]
    );
}

#[tokio::test]
async fn blob_affinity_values_are_decoded_by_their_runtime_storage_class() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    connection
        .execute("CREATE TABLE flexible_blob (value BLOB)")
        .await
        .unwrap();
    connection
        .execute("INSERT INTO flexible_blob VALUES ('42'), (42), (1.5), (X'00FF'), (NULL)")
        .await
        .unwrap();

    let result = connection
        .query("SELECT value, typeof(value) FROM flexible_blob")
        .await
        .unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![Value::Text("42".into()), Value::Text("text".into())],
            vec![Value::Int(42), Value::Text("integer".into())],
            vec![Value::Float(1.5), Value::Text("real".into())],
            vec![Value::Bytes(vec![0, 255]), Value::Text("blob".into())],
            vec![Value::Null, Value::Text("null".into())],
        ]
    );
}

#[tokio::test]
async fn json_each_values_keep_their_runtime_storage_classes() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    let result = connection
        .query(
            r#"SELECT key, value, type, typeof(value), atom, typeof(atom)
               FROM json_each('[1,1.25,"text","",null,true,false,{"x":1},[2]]')
               ORDER BY key"#,
        )
        .await
        .unwrap();

    assert_eq!(
        result.rows,
        vec![
            vec![
                Value::Int(0),
                Value::Int(1),
                Value::Text("integer".into()),
                Value::Text("integer".into()),
                Value::Int(1),
                Value::Text("integer".into()),
            ],
            vec![
                Value::Int(1),
                Value::Float(1.25),
                Value::Text("real".into()),
                Value::Text("real".into()),
                Value::Float(1.25),
                Value::Text("real".into()),
            ],
            vec![
                Value::Int(2),
                Value::Text("text".into()),
                Value::Text("text".into()),
                Value::Text("text".into()),
                Value::Text("text".into()),
                Value::Text("text".into()),
            ],
            vec![
                Value::Int(3),
                Value::Text("".into()),
                Value::Text("text".into()),
                Value::Text("text".into()),
                Value::Text("".into()),
                Value::Text("text".into()),
            ],
            vec![
                Value::Int(4),
                Value::Null,
                Value::Text("null".into()),
                Value::Text("null".into()),
                Value::Null,
                Value::Text("null".into()),
            ],
            vec![
                Value::Int(5),
                Value::Int(1),
                Value::Text("true".into()),
                Value::Text("integer".into()),
                Value::Int(1),
                Value::Text("integer".into()),
            ],
            vec![
                Value::Int(6),
                Value::Int(0),
                Value::Text("false".into()),
                Value::Text("integer".into()),
                Value::Int(0),
                Value::Text("integer".into()),
            ],
            vec![
                Value::Int(7),
                Value::Text(r#"{"x":1}"#.into()),
                Value::Text("object".into()),
                Value::Text("text".into()),
                Value::Null,
                Value::Text("null".into()),
            ],
            vec![
                Value::Int(8),
                Value::Text("[2]".into()),
                Value::Text("array".into()),
                Value::Text("text".into()),
                Value::Null,
                Value::Text("null".into()),
            ],
        ]
    );
}

#[tokio::test]
async fn json_operators_keep_json_and_sql_value_storage_classes() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    let result = connection
        .query(
            r#"WITH source(document) AS (
                   VALUES (json('{"integer":42,"real":1.25,"text":"","numeric_text":"42","null":null,
                                 "boolean":true,"object":{"x":1},"array":[2]}'))
               )
               SELECT document -> '$.integer', typeof(document -> '$.integer'),
                      document ->> '$.integer', typeof(document ->> '$.integer'),
                      document -> '$.real', typeof(document -> '$.real'),
                      document ->> '$.real', typeof(document ->> '$.real'),
                      document -> '$.numeric_text', typeof(document -> '$.numeric_text'),
                      document ->> '$.numeric_text', typeof(document ->> '$.numeric_text'),
                      document -> '$.text', typeof(document -> '$.text'),
                      document ->> '$.text', typeof(document ->> '$.text'),
                      document -> '$.null', typeof(document -> '$.null'),
                      document ->> '$.null', typeof(document ->> '$.null'),
                      document -> '$.boolean', typeof(document -> '$.boolean'),
                      document ->> '$.boolean', typeof(document ->> '$.boolean'),
                      document -> '$.object', typeof(document -> '$.object'),
                      document ->> '$.object', typeof(document ->> '$.object'),
                      document -> '$.array', typeof(document -> '$.array'),
                      document ->> '$.array', typeof(document ->> '$.array')
               FROM source"#,
        )
        .await
        .unwrap();

    assert_eq!(
        result.rows,
        vec![vec![
            Value::Text("42".into()),
            Value::Text("text".into()),
            Value::Int(42),
            Value::Text("integer".into()),
            Value::Text("1.25".into()),
            Value::Text("text".into()),
            Value::Float(1.25),
            Value::Text("real".into()),
            Value::Text("\"42\"".into()),
            Value::Text("text".into()),
            Value::Text("42".into()),
            Value::Text("text".into()),
            Value::Text("\"\"".into()),
            Value::Text("text".into()),
            Value::Text(String::new()),
            Value::Text("text".into()),
            Value::Text("null".into()),
            Value::Text("text".into()),
            Value::Null,
            Value::Text("null".into()),
            Value::Text("true".into()),
            Value::Text("text".into()),
            Value::Int(1),
            Value::Text("integer".into()),
            Value::Text(r#"{"x":1}"#.into()),
            Value::Text("text".into()),
            Value::Text(r#"{"x":1}"#.into()),
            Value::Text("text".into()),
            Value::Text("[2]".into()),
            Value::Text("text".into()),
            Value::Text("[2]".into()),
            Value::Text("text".into()),
        ]]
    );
}

#[tokio::test]
async fn json_each_object_keys_keep_their_text_values_and_storage_classes() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    let result = connection
        .query(
            r#"SELECT key, value, type, typeof(key), typeof(value), atom, typeof(atom)
               FROM json_each('{"":null,"01":true,"NULL":"","雪":{"x":1}}')
               ORDER BY key"#,
        )
        .await
        .unwrap();

    assert_eq!(
        result.rows,
        vec![
            vec![
                Value::Text(String::new()),
                Value::Null,
                Value::Text("null".into()),
                Value::Text("text".into()),
                Value::Text("null".into()),
                Value::Null,
                Value::Text("null".into()),
            ],
            vec![
                Value::Text("01".into()),
                Value::Int(1),
                Value::Text("true".into()),
                Value::Text("text".into()),
                Value::Text("integer".into()),
                Value::Int(1),
                Value::Text("integer".into()),
            ],
            vec![
                Value::Text("NULL".into()),
                Value::Text(String::new()),
                Value::Text("text".into()),
                Value::Text("text".into()),
                Value::Text("text".into()),
                Value::Text(String::new()),
                Value::Text("text".into()),
            ],
            vec![
                Value::Text("雪".into()),
                Value::Text(r#"{"x":1}"#.into()),
                Value::Text("object".into()),
                Value::Text("text".into()),
                Value::Text("text".into()),
                Value::Null,
                Value::Text("null".into()),
            ],
        ]
    );
}

#[tokio::test]
async fn json_object_and_array_results_remain_exact_text() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    let result = connection
        .query(
            "SELECT json_object('empty', '', 'null', NULL, 'number', 7), \
                    typeof(json_object('empty', '', 'null', NULL, 'number', 7)), \
                    json_array(1, 1.25, '', NULL, json('true'), json('{\"x\":1}')), \
                    typeof(json_array(1, 1.25, '', NULL, json('true'), json('{\"x\":1}'))) ",
        )
        .await
        .unwrap();

    assert_eq!(
        result.rows,
        vec![vec![
            Value::Text(r#"{"empty":"","null":null,"number":7}"#.into()),
            Value::Text("text".into()),
            Value::Text(r#"[1,1.25,"",null,true,{"x":1}]"#.into()),
            Value::Text("text".into()),
        ]]
    );
}

#[tokio::test]
async fn jsonb_results_remain_binary_blobs_with_native_json_content() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    let result = connection
        .query(
            "SELECT jsonb('{\"empty\":\"\",\"null\":null,\"nested\":[1,true]}'), \
                    typeof(jsonb('{\"empty\":\"\",\"null\":null,\"nested\":[1,true]}')), \
                    json(jsonb('{\"empty\":\"\",\"null\":null,\"nested\":[1,true]}')), \
                    hex(jsonb('{\"empty\":\"\",\"null\":null,\"nested\":[1,true]}'))",
        )
        .await
        .unwrap();

    let [
        Value::Bytes(bytes),
        Value::Text(storage_class),
        Value::Text(json_text),
        Value::Text(native_hex),
    ] = &result.rows[0]
    else {
        panic!("SQLite JSONB result did not remain a byte value")
    };
    assert!(!bytes.is_empty());
    assert_eq!(
        native_hex,
        &bytes.iter().map(|byte| format!("{byte:02X}")).collect::<String>()
    );
    assert_eq!(storage_class, "blob");
    assert_eq!(json_text, r#"{"empty":"","null":null,"nested":[1,true]}"#);
}

#[tokio::test]
async fn declared_enum_values_follow_sqlite_numeric_affinity_and_keep_runtime_kinds() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    connection.execute("CREATE TABLE enum_like (value ENUM)").await.unwrap();
    connection
        .execute("INSERT INTO enum_like VALUES ('queued'), ('3.5'), ('7'), (X'00FF'), (NULL)")
        .await
        .unwrap();

    let result = connection
        .query("SELECT value, typeof(value), quote(value) FROM enum_like ORDER BY rowid")
        .await
        .unwrap();
    assert_eq!(result.columns[0].data_type, "ENUM");
    assert_eq!(
        result.rows,
        vec![
            vec![
                Value::Text("queued".into()),
                Value::Text("text".into()),
                Value::Text("'queued'".into())
            ],
            vec![Value::Float(3.5), Value::Text("real".into()), Value::Text("3.5".into())],
            vec![Value::Int(7), Value::Text("integer".into()), Value::Text("7".into())],
            vec![
                Value::Bytes(vec![0, 255]),
                Value::Text("blob".into()),
                Value::Text("X'00FF'".into())
            ],
            vec![Value::Null, Value::Text("null".into()), Value::Text("NULL".into())],
        ]
    );
}

#[tokio::test]
async fn invalid_declared_temporal_values_remain_text() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    connection
        .execute("CREATE TABLE malformed_temporals (day DATE, clock TIME, moment DATETIME, legacy_moment TIMESTAMP)")
        .await
        .unwrap();
    connection
        .execute(
            "INSERT INTO malformed_temporals VALUES \
             ('2026-13-40', '25:61:62', 'not-a-datetime', '2026-13-40 25:61:62')",
        )
        .await
        .unwrap();

    let result = connection
        .query("SELECT day, clock, moment, legacy_moment FROM malformed_temporals")
        .await
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![
            Value::Text("2026-13-40".into()),
            Value::Text("25:61:62".into()),
            Value::Text("not-a-datetime".into()),
            Value::Text("2026-13-40 25:61:62".into()),
        ]]
    );
}

#[tokio::test]
async fn declared_temporals_preserve_offsets_and_sqlite_storage_classes() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    connection
        .execute("CREATE TABLE temporal_storage (day DATE, clock TIME, moment DATETIME, legacy TIMESTAMP)")
        .await
        .unwrap();
    connection
        .execute(
            "INSERT INTO temporal_storage VALUES \
             ('2024-01-01', '10:00:00+05:00', '2024-01-01 10:00:00+05:00', '2024-01-01T10:00:00Z'), \
             (1700000000, 1700000000, 1700000000, 1700000000), \
             (-0.5, -0.5, -0.5, -0.5), \
             (X'00FF', X'00FF', X'00FF', X'00FF')",
        )
        .await
        .unwrap();

    let result = connection
        .query(
            "SELECT day, typeof(day), clock, typeof(clock), moment, typeof(moment), legacy, typeof(legacy) \
             FROM temporal_storage",
        )
        .await
        .unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![
                Value::Date(NaiveDate::from_ymd_opt(2024, 1, 1).unwrap()),
                Value::Text("text".into()),
                Value::Text("10:00:00+05:00".into()),
                Value::Text("text".into()),
                Value::Text("2024-01-01 10:00:00+05:00".into()),
                Value::Text("text".into()),
                Value::Text("2024-01-01T10:00:00Z".into()),
                Value::Text("text".into()),
            ],
            vec![
                Value::Int(1_700_000_000),
                Value::Text("integer".into()),
                Value::Int(1_700_000_000),
                Value::Text("integer".into()),
                Value::Int(1_700_000_000),
                Value::Text("integer".into()),
                Value::Int(1_700_000_000),
                Value::Text("integer".into()),
            ],
            vec![
                Value::Float(-0.5),
                Value::Text("real".into()),
                Value::Float(-0.5),
                Value::Text("real".into()),
                Value::Float(-0.5),
                Value::Text("real".into()),
                Value::Float(-0.5),
                Value::Text("real".into()),
            ],
            vec![
                Value::Bytes(vec![0, 255]),
                Value::Text("blob".into()),
                Value::Bytes(vec![0, 255]),
                Value::Text("blob".into()),
                Value::Bytes(vec![0, 255]),
                Value::Text("blob".into()),
                Value::Bytes(vec![0, 255]),
                Value::Text("blob".into()),
            ],
        ]
    );
}

#[tokio::test]
async fn optimistic_update_matches_offset_timestamp_text_without_changing_storage() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    connection
        .execute("CREATE TABLE temporal_key (id INTEGER PRIMARY KEY, moment DATETIME)")
        .await
        .unwrap();
    connection
        .execute("INSERT INTO temporal_key VALUES (1, '2024-01-01T10:00:00Z')")
        .await
        .unwrap();
    let original = connection
        .query("SELECT moment FROM temporal_key WHERE id = 1")
        .await
        .unwrap()
        .rows[0][0]
        .clone();
    let columns = [
        ColumnInfo {
            name: "id".into(),
            data_type: "INTEGER".into(),
            nullable: false,
            primary_key: true,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        },
        ColumnInfo {
            name: "moment".into(),
            data_type: "DATETIME".into(),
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
        },
    ];
    let (sql, params) = build_optimistic_keyed_update(
        "sqlite",
        None,
        "temporal_key",
        &columns,
        &[(1, original, Value::Text("2024-01-01T11:00:00Z".into()))],
        &[Value::Int(1)],
    )
    .unwrap();
    let outcome = connection.execute_params(&sql, &params).await.unwrap();
    assert_eq!(outcome.rows_affected, 1);
    let result = connection
        .query("SELECT moment, typeof(moment) FROM temporal_key WHERE id = 1")
        .await
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![
            Value::Text("2024-01-01T11:00:00Z".into()),
            Value::Text("text".into())
        ]]
    );
}

#[tokio::test]
async fn a_time_text_read_and_written_back_keeps_its_stored_spelling() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    connection
        .execute("CREATE TABLE clocks (id INTEGER PRIMARY KEY, clock TIME)")
        .await
        .unwrap();
    let stored = ["00:00:00.5", "13:45:30", "23:59:59.999999", "00:00:00.500", "13:45"];
    for (id, text) in stored.iter().enumerate() {
        connection
            .execute(&format!("INSERT INTO clocks VALUES ({id}, '{text}')"))
            .await
            .unwrap();
    }
    let read = connection.query("SELECT clock FROM clocks ORDER BY id").await.unwrap();
    let values: Vec<Value> = read.rows.iter().map(|row| row[0].clone()).collect();
    let time = |text: &str| Value::Time(text.parse().unwrap());
    assert_eq!(
        values,
        vec![
            Value::Text("00:00:00.5".into()),
            time("13:45:30"),
            time("23:59:59.999999"),
            Value::Text("00:00:00.500".into()),
            Value::Text("13:45".into()),
        ]
    );
    for (id, value) in values.iter().enumerate() {
        let id = i64::try_from(id).unwrap();
        connection
            .execute_params(
                "UPDATE clocks SET clock = ? WHERE id = ?",
                &[value.clone(), Value::Int(id)],
            )
            .await
            .unwrap();
    }
    let written = connection
        .query("SELECT CAST(clock AS TEXT), typeof(clock) FROM clocks ORDER BY id")
        .await
        .unwrap();
    let expected: Vec<Vec<Value>> = stored
        .iter()
        .map(|text| vec![Value::Text((*text).into()), Value::Text("text".into())])
        .collect();
    assert_eq!(written.rows, expected);
}

#[tokio::test]
async fn bound_blob_in_text_column_is_preserved_and_strict_table_refuses_it() {
    let connection = SqliteDriver.connect(memory_options()).await.unwrap();
    connection.execute("CREATE TABLE flexible (value TEXT)").await.unwrap();
    connection
        .execute("CREATE TABLE strict_text (value TEXT) STRICT")
        .await
        .unwrap();
    let value = Value::Bytes(vec![0, 255]);
    connection
        .execute_params("INSERT INTO flexible VALUES (?)", std::slice::from_ref(&value))
        .await
        .unwrap();
    let result = connection
        .query("SELECT value, typeof(value) FROM flexible")
        .await
        .unwrap();
    assert_eq!(result.rows[0], vec![value.clone(), Value::Text("blob".into())]);
    assert!(
        connection
            .execute_params("INSERT INTO strict_text VALUES (?)", &[value])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn csv_round_trip_preserves_real_stored_in_integer_affinity() {
    use bookie_core::export::{CsvOptions, render_csv};
    use bookie_core::import::{CsvImportOptions, ImportTarget, build_insert_plan, read_csv};
    let conn = SqliteDriver.connect(memory_options()).await.unwrap();
    conn.execute("CREATE TABLE original (value INTEGER)").await.unwrap();
    conn.execute("INSERT INTO original VALUES (3.5)").await.unwrap();
    conn.execute("CREATE TABLE restored (value INTEGER)").await.unwrap();
    let original = conn.query("SELECT value FROM original").await.unwrap();
    let columns = conn.fetch_columns(None, "restored").await.unwrap();
    let options = CsvOptions {
        preserve_sqlite_result_types: true,
        ..Default::default()
    };
    let csv = render_csv(&columns, &original.rows, &options);
    let import = CsvImportOptions::default();
    let sheet = read_csv(csv.as_bytes(), &import, None).unwrap();
    let target = ImportTarget {
        driver_id: "sqlite",
        capabilities: Default::default(),
        schema: None,
        table: "restored",
        columns: &columns,
        mapping: &[Some(0)],
    };
    let plan = build_insert_plan(&target, &sheet, &import).unwrap();
    conn.execute_params(&plan.statement, &plan.rows[0]).await.unwrap();
    let check = conn.query("SELECT value, typeof(value) FROM restored").await.unwrap();
    assert_eq!(check.rows[0], vec![Value::Float(3.5), Value::Text("real".into())]);
}
