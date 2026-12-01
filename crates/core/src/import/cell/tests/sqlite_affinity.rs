use super::*;

#[test]
fn sqlite_numeric_affinity_text_fallback_does_not_apply_to_other_drivers() {
    let options = CsvImportOptions::default();
    for (data_type, expected_error) in [
        ("INTEGER", CellError::NotAnInteger),
        ("REAL", CellError::NotANumber),
        ("NUMERIC", CellError::NotANumber),
    ] {
        let target = column("value", data_type);
        assert_eq!(
            value_for("not numeric", &target, &options, "sqlite"),
            Ok(Value::Text("not numeric".into())),
            "SQLite affinity stores nonnumeric input as text for {data_type}"
        );
        assert_eq!(
            value_for("not numeric", &target, &options, "mysql").unwrap_err(),
            expected_error,
            "the SQLite fallback must not mask a type error for {data_type}"
        );
        assert_eq!(
            value_for("not numeric", &target, &options, "mssql").unwrap_err(),
            expected_error,
            "the SQLite fallback must not mask a type error for {data_type}"
        );
    }
    for (data_type, text, expected_error) in [
        ("INTEGER", "9223372036854775808", CellError::NotAnInteger),
        ("REAL", "1e999", CellError::NotANumber),
        ("REAL", "1e-400", CellError::NotANumber),
        ("NUMERIC", "0.123456789012345678901234567890123", CellError::NotANumber),
    ] {
        assert_eq!(
            value_for(text, &column("value", data_type), &options, "sqlite").unwrap_err(),
            expected_error,
            "numeric-looking overflow, underflow or excess precision must not fall back for {data_type}"
        );
    }
}

#[test]
fn sqlite_unrecognized_numeric_affinity_types_parse_numeric_values_safely() {
    let options = CsvImportOptions::default();
    let target = column("value", "ENUM");
    let strict_any = column("any_value", "ANY");
    assert_eq!(
        value_for("42", &strict_any, &options, "sqlite"),
        Ok(Value::Text("42".into())),
        "without table strictness metadata, ANY keeps its conservative text import"
    );
    assert_eq!(
        value_for("queued", &target, &options, "sqlite"),
        Ok(Value::Text("queued".into()))
    );
    assert_eq!(
        value_for("3.5", &target, &options, "sqlite"),
        Ok(Value::Decimal(Decimal::new(35, 1)))
    );
    for unsafe_number in ["1e999", "1e-400", "0.123456789012345678901234567890123"] {
        assert_eq!(
            value_for(unsafe_number, &target, &options, "sqlite"),
            Err(CellError::NotANumber),
            "unsafe SQLite NUMERIC-affinity input must be refused: {unsafe_number}"
        );
    }
    assert_eq!(
        value_for("3.5", &target, &options, "postgres"),
        Ok(Value::Text("3.5".into()))
    );
}

#[test]
fn sqlite_csv_tagged_values_follow_any_unknown_and_blob_column_contracts() {
    let options = CsvImportOptions::default();
    let tagged_integer = "bookie:sqlite-any:v1:integer:42";
    let tagged_bytes = "bookie:sqlite-any:v1:blob:00ff";

    for data_type in ["", "NULL"] {
        assert_eq!(
            value_for(tagged_integer, &column("value", data_type), &options, "sqlite"),
            Ok(Value::Int(42)),
            "unknown SQLite column type {data_type:?} must retain tagged runtime types"
        );
    }

    assert_eq!(
        value_for(tagged_bytes, &column("value", "BLOB"), &options, "sqlite"),
        Ok(Value::Bytes(vec![0, 255]))
    );
    for data_type in ["TEXT", "INTEGER", "REAL"] {
        assert_eq!(
            value_for(tagged_bytes, &column("value", data_type), &options, "sqlite"),
            Ok(Value::Bytes(vec![0, 255])),
            "SQLite can store BLOBs in {data_type} columns"
        );
    }
}

#[test]
fn sqlite_csv_tags_restore_numeric_affinity_runtime_types_or_refuse_coercion() {
    let options = CsvImportOptions::default();
    let tagged = |value: Value| crate::sqlite_any_csv::encode(&value).unwrap();
    let numeric = column("value", "NUMERIC");

    for (value, expected) in [
        (Value::Int(7), Value::Int(7)),
        (Value::Float(1.5), Value::Float(1.5)),
        (Value::Text("label".into()), Value::Text("label".into())),
        (Value::Bytes(vec![0, 255]), Value::Bytes(vec![0, 255])),
    ] {
        assert_eq!(value_for(&tagged(value), &numeric, &options, "sqlite"), Ok(expected));
    }
    assert_eq!(
        value_for(&tagged(Value::Text("007".into())), &numeric, &options, "sqlite"),
        Err(CellError::SqliteAffinityChangesText)
    );
}

#[test]
fn sqlite_temporal_csv_import_preserves_original_text() {
    let options = CsvImportOptions::default();
    for (data_type, text) in [
        ("DATE", "2024-2-29"),
        ("TIME", "00:00:00.5"),
        ("DATETIME", "2024-02-29 13:45"),
    ] {
        assert_eq!(
            value_for(text, &column("value", data_type), &options, "sqlite"),
            Ok(Value::Text(text.into()))
        );
    }
}

#[test]
fn sqlite_csv_import_refuses_invalid_utf8_text_before_binding() {
    let options = CsvImportOptions::default();
    let tagged = tagged_text_bytes();
    assert_eq!(
        value_for(&tagged, &column("value", "TEXT"), &options, "sqlite"),
        Err(CellError::SqliteTextBytesUnsupported)
    );
}

fn tagged_text_bytes() -> String {
    crate::sqlite_any_csv::encode(&Value::TextBytes(vec![0xff])).unwrap()
}

#[test]
fn escaped_sqlite_tag_like_text_is_restored_exactly() {
    let options = CsvImportOptions::default();
    let literal = "bookie:sqlite-any:v1:integer:42";
    let escaped = crate::sqlite_any_csv::encode(&Value::Text(literal.into())).unwrap();
    assert_eq!(
        value_for(&escaped, &column("value", "TEXT"), &options, "sqlite"),
        Ok(Value::Text(literal.into()))
    );
}
