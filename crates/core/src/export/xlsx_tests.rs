use super::*;
use crate::export::test_support::column;

fn workbook_parts(values: &[Value]) -> (String, String) {
    use std::io::{Cursor, Read};

    let mut writer = XlsxWriter::new(values.len(), false).unwrap();
    let mut output = Vec::new();
    writer.begin(&mut output, &[column("value")]).unwrap();
    for (index, value) in values.iter().enumerate() {
        writer
            .write_row(&mut output, index, std::slice::from_ref(value))
            .unwrap();
    }
    writer.finish(&mut output).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(output)).unwrap();
    let mut sheet = String::new();
    archive
        .by_name("xl/worksheets/sheet1.xml")
        .unwrap()
        .read_to_string(&mut sheet)
        .unwrap();
    let strings = match archive.by_name("xl/sharedStrings.xml") {
        Ok(mut strings) => {
            let mut xml = String::new();
            strings.read_to_string(&mut xml).unwrap();
            xml
        }
        Err(_) => sheet.clone(),
    };
    (sheet, strings)
}

#[test]
fn value_contract_workbook_preserves_wide_integers_and_exact_decimals_as_text() {
    let corpus: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/data/value-contract.json"
    )))
    .unwrap();
    let mut values = vec![Value::Int(1_000_000_000_000_000), Value::Int(-1_000_000_000_000_000)];
    values.extend([
        Value::Text("-170141183460469231731687303715884105728".into()),
        Value::Text("170141183460469231731687303715884105727".into()),
        Value::Text("340282366920938463463374607431768211455".into()),
    ]);
    for text in corpus["integers"].as_array().unwrap() {
        let value: i64 = text.as_str().unwrap().parse().unwrap();
        if value.unsigned_abs() > 999_999_999_999_999 {
            values.push(Value::Int(value));
        }
    }
    for text in corpus["decimals"].as_array().unwrap() {
        values.push(Value::Decimal(text.as_str().unwrap().parse().unwrap()));
    }
    let (sheet, _) = workbook_parts(&values);
    for (index, value) in values.iter().enumerate() {
        let row = index + 2;
        let text = value_to_text(value).unwrap();
        assert!(
            sheet.contains(&format!("<c r=\"A{row}\" t=\"inlineStr\"><is><t>{text}</t></is></c>")),
            "{value:?}: {sheet}"
        );
    }
}

#[test]
fn value_contract_workbook_keeps_text_null_labels_as_strings_and_sql_null_blank() {
    let (sheet, strings) = workbook_parts(&[
        Value::Text("NULL".into()),
        Value::Text("東京".into()),
        Value::Text("<tag>&amp;".into()),
        Value::Text("=1+1".into()),
        Value::Null,
    ]);

    for row in 2..=5 {
        assert!(sheet.contains(&format!("<c r=\"A{row}\" t=\"inlineStr\">")), "{sheet}");
    }
    assert!(strings.contains("<t>NULL</t>"), "{strings}");
    assert!(strings.contains("<t>東京</t>"), "{strings}");
    assert!(strings.contains("<t>&lt;tag&gt;&amp;amp;</t>"), "{strings}");
    assert!(strings.contains("<t>=1+1</t>"), "{strings}");
    assert!(sheet.contains("<c r=\"A6\" s=\""), "{sheet}");
    assert!(!sheet.contains("<f>"), "{sheet}");
}

#[test]
fn xlsx_round_trip_preserves_trailing_all_null_rows() {
    let mut writer = XlsxWriter::new(2, false).unwrap();
    let mut output = Vec::new();
    writer.begin(&mut output, &[column("id"), column("note")]).unwrap();
    writer.write_row(&mut output, 0, &[Value::Int(1), Value::Null]).unwrap();
    writer.write_row(&mut output, 1, &[Value::Null, Value::Null]).unwrap();
    writer.finish(&mut output).unwrap();

    assert_eq!(crate::import::xlsx_to_csv(&output).unwrap(), b"id,note\n1,\n,\n");
}

#[test]
fn paged_xlsx_export_round_trips_rows_from_separate_pages() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("paged.xlsx");
    let columns = [column("id"), column("payload")];
    let csv = crate::export::CsvOptions::default();
    let export = crate::export::ResultExport {
        format: crate::export::ResultFormat::Xlsx,
        csv: &csv,
        sql: None,
    };
    let mut pages = std::collections::VecDeque::from([
        vec![vec![Value::Int(1), Value::Text("first".into())]],
        vec![vec![Value::Int(2), Value::Text("second".into())]],
    ]);

    crate::export::write_paged_file(&path, &columns, 2, &export, || Ok(pages.pop_front()), || false, |_| {}).unwrap();

    let output = std::fs::read(path).unwrap();
    assert_eq!(
        crate::import::xlsx_to_csv(&output).unwrap(),
        b"id,payload\n1,first\n2,second\n"
    );
}

#[test]
fn paged_xlsx_export_writes_two_hundred_thousand_rows() {
    use std::io::BufRead;

    const ROWS: usize = 200_000;
    const PAGE_SIZE: usize = 512;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("large-paged.xlsx");
    let columns = [column("id"), column("payload")];
    let csv = crate::export::CsvOptions::default();
    let export = crate::export::ResultExport {
        format: crate::export::ResultFormat::Xlsx,
        csv: &csv,
        sql: None,
    };
    let mut next = 0;
    let written = std::cell::Cell::new(0);

    crate::export::write_paged_file(
        &path,
        &columns,
        ROWS,
        &export,
        || {
            if next == ROWS {
                return Ok(None);
            }
            let end = (next + PAGE_SIZE).min(ROWS);
            let page = (next..end)
                .map(|id| vec![Value::Int(i64::try_from(id).unwrap()), Value::Text(format!("row {id}"))])
                .collect();
            next = end;
            Ok(Some(page))
        },
        || false,
        |count| written.set(count),
    )
    .unwrap();

    assert_eq!(written.get(), ROWS);
    let file = std::fs::File::open(&path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let sheet = archive.by_name("xl/worksheets/sheet1.xml").unwrap();
    let mut sheet = std::io::BufReader::new(sheet);
    let mut tag = Vec::new();
    let mut sheet_rows = 0;
    while sheet.read_until(b'>', &mut tag).unwrap() > 0 {
        sheet_rows += usize::from(tag.starts_with(b"<row "));
        tag.clear();
    }
    assert_eq!(sheet_rows, ROWS + 1);
}

#[test]
fn sqlite_result_type_preserving_workbook_tags_unknown_and_any_column_values() {
    let mut writer = XlsxWriter::new(1, true).unwrap();
    let mut output = Vec::new();
    let mut any = column("any");
    any.data_type = "ANY".into();
    writer
        .begin(
            &mut output,
            &[
                ColumnInfo {
                    data_type: String::new(),
                    ..column("value")
                },
                any,
            ],
        )
        .unwrap();
    writer
        .write_row(&mut output, 0, &[Value::Int(7), Value::Text("42".into())])
        .unwrap();
    writer.finish(&mut output).unwrap();

    assert_eq!(
        crate::import::xlsx_to_csv(&output).unwrap(),
        b"value,any\nbookie:sqlite-any:v1:integer:7,bookie:sqlite-any:v1:text:42\n"
    );
}

#[test]
fn value_contract_workbook_preserves_temporal_precision_and_timezone_as_text() {
    let cases = [
        (Value::Date("1899-12-31".parse().unwrap()), "1899-12-31"),
        (Value::Date("0000-01-01".parse().unwrap()), "0001-01-01 BC"),
        (Value::Date("+10000-01-01".parse().unwrap()), "10000-01-01"),
        (Value::Time("12:34:56.123456789".parse().unwrap()), "12:34:56.123456789"),
        (
            Value::DateTime("2026-09-27T12:34:56.123456789".parse().unwrap()),
            "2026-09-27 12:34:56.123456789",
        ),
        (
            Value::DateTime("0000-01-01T00:00:00".parse().unwrap()),
            "0001-01-01 00:00:00 BC",
        ),
        (
            Value::TimestampTz("2024-11-03T05:30:00Z".parse().unwrap()),
            "2024-11-03T05:30:00+00:00",
        ),
        (
            Value::TimestampTz("2024-11-03T06:30:00Z".parse().unwrap()),
            "2024-11-03T06:30:00+00:00",
        ),
        (
            Value::TimestampTz("2026-09-27T12:34:56.123456789+05:30".parse().unwrap()),
            "2026-09-27T07:04:56.123456789+00:00",
        ),
    ];
    for (value, expected) in cases {
        let (sheet, strings) = workbook_parts(std::slice::from_ref(&value));
        assert!(strings.contains(&format!("<t>{expected}</t>")), "{value:?}: {strings}");
        assert!(sheet.contains("<c r=\"A2\" t=\"inlineStr\">"), "{value:?}: {sheet}");
    }
}

#[test]
fn value_contract_workbook_keeps_supported_whole_second_temporals_numeric() {
    for (value, serial) in [
        (Value::Date("1900-01-01".parse().unwrap()), "1"),
        (Value::Date("9999-12-31".parse().unwrap()), "2958465"),
        (Value::Time("12:00:00".parse().unwrap()), "0.5"),
        (Value::DateTime("1900-01-01T12:00:00".parse().unwrap()), "1.5"),
        (Value::DateTime("9999-12-31T00:00:00".parse().unwrap()), "2958465"),
    ] {
        let (sheet, _) = workbook_parts(std::slice::from_ref(&value));
        assert!(sheet.contains("<c r=\"A2\" s=\""), "{value:?}: {sheet}");
        assert!(sheet.contains(&format!("<v>{serial}</v></c>")), "{value:?}: {sheet}");
    }
}

#[test]
fn value_contract_workbook_float_specials_stay_distinct_from_null() {
    let (sheet, strings) = workbook_parts(&[
        Value::Float(1.25),
        Value::Float(f64::NAN),
        Value::Float(f64::INFINITY),
        Value::Float(f64::NEG_INFINITY),
        Value::Null,
    ]);
    assert!(sheet.contains("<c r=\"A2\"><v>1.25</v></c>"), "{sheet}");
    for text in ["NaN", "inf", "-inf"] {
        assert!(strings.contains(&format!("<t>{text}</t>")), "{strings}");
    }
    for row in [3, 4, 5] {
        assert!(sheet.contains(&format!("<c r=\"A{row}\" t=\"inlineStr\">")), "{sheet}");
    }
    assert!(sheet.contains("<c r=\"A6\" s=\""), "{sheet}");
}

#[test]
fn value_contract_workbook_keeps_excel_precision_risk_floats_as_text() {
    let values = [
        -0.0,
        f64::from_bits(1),
        f64::from_bits(0x3ff0_0000_0000_0001),
        1.234_567_890_123_456,
        1.234_567_890_123_456_7,
        1.0e-320,
        f64::MAX,
    ];
    let (sheet, strings) = workbook_parts(&values.map(Value::Float));

    for (index, value) in values.into_iter().enumerate() {
        let row = index + 2;
        assert!(sheet.contains(&format!("<c r=\"A{row}\" t=\"inlineStr\">")), "{sheet}");
        assert!(strings.contains(&format!("<t>{value}</t>")), "{strings}");
    }
}

#[test]
fn value_contract_workbook_keeps_excel_safe_floats_numeric() {
    let values = [
        0.0,
        123.5,
        2.2251e-308,
        1.0e-100,
        1.234_567_890_123_45,
        999_999_999_999_999.0,
        9.99999999999999e307,
    ];
    let (sheet, _) = workbook_parts(&values.map(Value::Float));

    for (index, expected) in values.into_iter().enumerate() {
        let row = index + 2;
        assert!(sheet.contains(&format!("<c r=\"A{row}\"><v>")), "{expected}: {sheet}");
    }
}

#[test]
fn value_contract_workbook_preserves_nested_extended_json_as_exact_text() {
    let value = Value::Json(Box::new(serde_json::json!({
        "decimal": {"$numberDecimal": "9.999999999999999999999999999999999E+6144"},
        "binary": {"$binary": {"base64": "AQID", "subType": "80"}},
        "date": {"$date": {"$numberLong": "9223372036854775807"}},
    })));
    let expected = value_to_text(&value).unwrap();
    let (sheet, strings) = workbook_parts(&[value]);

    assert!(sheet.contains("<c r=\"A2\" t=\"inlineStr\">"), "{sheet}");
    assert!(strings.contains(&format!("<t>{expected}</t>")), "{strings}");
    assert!(strings.contains("$numberDecimal"), "{strings}");
    assert!(strings.contains("$numberLong"), "{strings}");
    assert!(strings.contains("\"subType\":\"80\""), "{strings}");
}

#[test]
fn value_contract_workbook_keeps_small_integers_numeric() {
    let (sheet, _) = workbook_parts(&[Value::Int(999_999_999_999_999), Value::Int(-7), Value::Int(0)]);
    assert!(sheet.contains("<c r=\"A2\"><v>999999999999999</v></c>"), "{sheet}");
    assert!(sheet.contains("<c r=\"A3\"><v>-7</v></c>"), "{sheet}");
    assert!(sheet.contains("<c r=\"A4\"><v>0</v></c>"), "{sheet}");
}

#[test]
fn a_result_over_the_sheet_limit_is_refused_with_the_limit_in_the_message() {
    let Err(error) = XlsxWriter::new(MAX_WORKBOOK_ROWS + 1, false) else {
        panic!("a result over the limit must be refused");
    };
    assert!(
        matches!(
            error,
            ExportError::WorkbookTooLarge {
                limit: MAX_WORKBOOK_ROWS,
                rows
            } if rows == MAX_WORKBOOK_ROWS + 1
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("1048575"), "{error}");
}

#[test]
fn value_contract_workbook_rejects_invalid_cell_coordinates_without_overflow() {
    assert_eq!(cell_column(16_383).unwrap(), 16_383);
    for index in [16_384, 65_535, usize::MAX] {
        assert!(
            matches!(cell_column(index), Err(ExportError::WorkbookColumnLimit { columns }) if columns == index.saturating_add(1))
        );
    }
    let mut writer = XlsxWriter::new(0, false).unwrap();
    writer.write_row(&mut Vec::new(), 1_048_574, &[Value::Int(1)]).unwrap();
    for index in [1_048_575, usize::MAX] {
        assert!(matches!(writer.write_row(&mut Vec::new(), index, &[Value::Int(1)]),
            Err(ExportError::WorkbookTooLarge { limit: 1_048_575, rows }) if rows == index.saturating_add(1)));
    }
}

#[test]
fn a_result_at_the_sheet_limit_is_accepted() {
    assert!(
        XlsxWriter::new(MAX_WORKBOOK_ROWS, false).is_ok(),
        "the limit itself must fit"
    );
}

#[test]
fn a_workbook_is_written_as_a_zip_container_with_one_sheet() {
    let Ok(mut writer) = XlsxWriter::new(1, false) else {
        panic!("one row fits");
    };
    let mut output: Vec<u8> = Vec::new();
    writer.begin(&mut output, &[column("id"), column("when")]).unwrap();
    writer
        .write_row(
            &mut output,
            0,
            &[Value::Int(7), Value::Date("2026-09-19".parse().unwrap())],
        )
        .unwrap();
    writer.finish(&mut output).unwrap();

    assert_eq!(&output[..2], b"PK");
    assert!(output.len() > 1000, "{}", output.len());
}

#[test]
fn value_honesty_xlsx_round_trip_keeps_booleans_zoned_time_binary_and_all_null_rows() {
    let mut payload = column("payload");
    payload.data_type = "BYTEA".into();
    let mut flag = column("flag");
    flag.data_type = "BOOLEAN".into();
    let mut at = column("at");
    at.data_type = "TIMESTAMPTZ".into();
    let columns = [payload, flag, at];
    let rows = vec![
        vec![
            Value::Bytes((0..=255u8).cycle().take(8_000).collect()),
            Value::Bool(true),
            Value::TimestampTz("2026-09-27T12:34:56.123456789+05:30".parse().unwrap()),
        ],
        vec![Value::Bytes(vec![]), Value::Bool(false), Value::Null],
        vec![Value::Null, Value::Null, Value::Null],
    ];
    let mut writer = XlsxWriter::new(rows.len(), false).unwrap();
    let mut output = Vec::new();
    writer.begin(&mut output, &columns).unwrap();
    for (index, row) in rows.iter().enumerate() {
        writer.write_row(&mut output, index, row).unwrap();
    }
    writer.finish(&mut output).unwrap();

    let csv = crate::import::xlsx_to_csv(&output).unwrap();
    let options = crate::import::CsvImportOptions::default();
    let sheet = crate::import::read_csv(&csv, &options, None).unwrap();
    let restored: Vec<Vec<Value>> = sheet
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            crate::import::row_to_values(&row, &[Some(0), Some(1), Some(2)], &columns, &options, index + 2).unwrap()
        })
        .collect();
    assert_eq!(restored, rows);
}
