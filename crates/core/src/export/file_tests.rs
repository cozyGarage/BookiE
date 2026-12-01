use super::*;
use crate::export::render_csv;
use crate::export::test_support::column;

fn result() -> QueryResult {
    QueryResult {
        columns: ["id", "id", "id_2"].map(column).to_vec(),
        rows: vec![vec![
            Value::Bytes(vec![0, 255]),
            Value::Text("=1+1".into()),
            Value::Int(-42),
        ]]
        .into(),
        truncated: false,
    }
}

fn plain(format: ResultFormat, options: &CsvOptions) -> ResultExport<'_> {
    ResultExport {
        format,
        csv: options,
        sql: None,
    }
}

fn exported(format: ResultFormat) -> String {
    String::from_utf8(exported_result(&result(), format)).unwrap()
}

fn exported_result(data: &QueryResult, format: ResultFormat) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("result");
    let options = CsvOptions::default();
    write_result_file(&path, data, &plain(format, &options), || false, |_| {}).unwrap();
    std::fs::read(path).unwrap()
}

fn duplicate_label_result() -> QueryResult {
    QueryResult {
        columns: vec![column("value"), column("value"), column("value")],
        rows: vec![vec![
            Value::Text("first".into()),
            Value::Text("second".into()),
            Value::Text("third".into()),
        ]]
        .into(),
        truncated: false,
    }
}

#[test]
fn mismatched_materialized_rows_refuse_without_replacing_existing_exports() {
    for (format, extension) in [(ResultFormat::Csv, "csv"), (ResultFormat::Json, "json")] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(format!("out.{extension}"));
        std::fs::write(&path, "previous export").unwrap();
        let data = QueryResult {
            columns: vec![column("id"), column("text")],
            rows: vec![vec![
                Value::Int(1),
                Value::Text("row".into()),
                Value::Text("late".into()),
            ]]
            .into(),
            truncated: false,
        };
        let options = CsvOptions::default();
        let result = write_result_file(&path, &data, &plain(format, &options), || false, |_| {});

        assert!(matches!(result, Err(ExportError::RowWidthMismatch { .. })));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "previous export");
    }
}

fn workbook_parts(bytes: Vec<u8>) -> (String, String) {
    use std::io::Read;

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut sheet = String::new();
    archive
        .by_name("xl/worksheets/sheet1.xml")
        .unwrap()
        .read_to_string(&mut sheet)
        .unwrap();
    let mut strings = String::new();
    archive
        .by_name("xl/sharedStrings.xml")
        .unwrap()
        .read_to_string(&mut strings)
        .unwrap();
    (sheet, strings)
}

fn shared_string_index(strings: &str, value: &str) -> usize {
    strings
        .split("<si>")
        .skip(1)
        .position(|entry| entry.starts_with(&format!("<t>{value}</t>")))
        .unwrap()
}

#[test]
fn duplicate_column_labels_keep_all_values_in_source_order_across_exports() {
    let data = duplicate_label_result();
    let csv = String::from_utf8(exported_result(&data, ResultFormat::Csv)).unwrap();
    assert_eq!(csv, "value,value,value\nfirst,second,third\n");
    assert_eq!(
        crate::export::render_tsv(&data.columns, &data.rows, true),
        "value\tvalue\tvalue\nfirst\tsecond\tthird"
    );
    assert_eq!(
        crate::export::render_markdown(&data.columns, &data.rows),
        "| value | value | value |\n| --- | --- | --- |\n| \"first\" | \"second\" | \"third\" |"
    );
    let json: serde_json::Value = serde_json::from_slice(&exported_result(&data, ResultFormat::Json)).unwrap();
    assert_eq!(json[0]["value"], "first");
    assert_eq!(json[0]["value_2"], "second");
    assert_eq!(json[0]["value_3"], "third");

    let markdown = String::from_utf8(exported_result(&data, ResultFormat::Markdown)).unwrap();
    assert_eq!(
        markdown,
        format!("{}\n", crate::export::render_markdown(&data.columns, &data.rows))
    );
    let (sheet, strings) = workbook_parts(exported_result(&data, ResultFormat::Xlsx));
    for (column, value) in [("A", "first"), ("B", "second"), ("C", "third")] {
        let index = shared_string_index(&strings, value);
        assert!(
            sheet.contains(&format!("<c r=\"{column}2\" t=\"s\"><v>{index}</v></c>")),
            "{sheet}"
        );
    }
}

#[test]
fn value_contract_workbook_empty_text_is_refused_without_losing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keep.xlsx");
    std::fs::write(&path, b"existing workbook").unwrap();
    let data = QueryResult {
        columns: vec![column("value")],
        rows: vec![vec![Value::Null], vec![Value::Text(String::new())]].into(),
        truncated: false,
    };
    let error = write_result_file(
        &path,
        &data,
        &plain(ResultFormat::Xlsx, &CsvOptions::default()),
        || false,
        |_| {},
    )
    .unwrap_err();
    assert!(error.to_string().contains("empty text at row 2, column 1"), "{error}");
    assert!(error.to_string().contains("JSON"), "{error}");
    assert_eq!(std::fs::read(&path).unwrap(), b"existing workbook");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn value_contract_html_nul_text_preserves_destination_and_reports_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keep.html");
    std::fs::write(&path, b"existing HTML").unwrap();
    let data = QueryResult {
        columns: vec![column("id"), column("note")],
        rows: vec![
            vec![Value::Int(1), Value::Text("valid".into())],
            vec![Value::Int(2), Value::Text("before\0after".into())],
        ]
        .into(),
        truncated: false,
    };
    let error = write_result_file(
        &path,
        &data,
        &plain(ResultFormat::Html, &CsvOptions::default()),
        || false,
        |_| {},
    )
    .unwrap_err();
    let message = error.to_string();
    assert!(message.contains("U+0000 at row 2, column 2"), "{message}");
    assert!(message.contains("JSON"), "{message}");
    assert_eq!(std::fs::read(&path).unwrap(), b"existing HTML");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn value_contract_xml_illegal_text_preserves_destination_and_reports_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keep.xml");
    std::fs::write(&path, b"existing XML").unwrap();
    for character in ['\0', '\u{b}', '\u{c}', '\u{1f}', '\u{fffe}', '\u{ffff}'] {
        let data = QueryResult {
            columns: vec![column("id"), column("note")],
            rows: vec![
                vec![Value::Int(1), Value::Text("valid".into())],
                vec![Value::Int(2), Value::Text(format!("before{character}after"))],
            ]
            .into(),
            truncated: false,
        };
        let error = write_result_file(
            &path,
            &data,
            &plain(ResultFormat::Xml, &CsvOptions::default()),
            || false,
            |_| {},
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("row 2, column 2"), "{message}");
        assert!(message.contains(&format!("U+{:04X}", character as u32)), "{message}");
        assert!(message.contains("JSON"), "{message}");
        assert_eq!(std::fs::read(&path).unwrap(), b"existing XML");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn value_contract_workbook_column_limit_failure_preserves_destination() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keep.xlsx");
    std::fs::write(&path, b"existing workbook").unwrap();
    let data = QueryResult {
        columns: (0..16_385).map(|index| column(&format!("column_{index}"))).collect(),
        rows: vec![].into(),
        truncated: false,
    };
    let error = write_result_file(
        &path,
        &data,
        &plain(ResultFormat::Xlsx, &CsvOptions::default()),
        || false,
        |_| {},
    )
    .unwrap_err();
    assert!(
        matches!(error, ExportError::WorkbookColumnLimit { columns: 16_385 }),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"existing workbook");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn value_contract_workbook_mid_export_cancellation_preserves_destination() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keep.xlsx");
    std::fs::write(&path, b"existing workbook").unwrap();
    let mut data = result();
    data.rows.push(data.rows[0].to_vec());
    let written = std::cell::Cell::new(0);
    let error = write_result_file(
        &path,
        &data,
        &plain(ResultFormat::Xlsx, &CsvOptions::default()),
        || written.get() > 0,
        |rows| written.set(rows),
    )
    .unwrap_err();
    assert!(error.is_cancelled(), "{error:?}");
    assert_eq!(written.get(), 1);
    assert_eq!(std::fs::read(&path).unwrap(), b"existing workbook");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn export_progress_reports_completed_rows_from_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("result.csv");
    let mut data = result();
    data.rows.push(data.rows[0].to_vec());
    let progress = std::cell::RefCell::new(Vec::new());

    write_result_file(
        &path,
        &data,
        &plain(ResultFormat::Csv, &CsvOptions::default()),
        || false,
        |rows| progress.borrow_mut().push(rows),
    )
    .unwrap();

    assert_eq!(*progress.borrow(), [1, 2]);
}

#[test]
fn file_and_clipboard_agree_and_cancellation_preserves_destination() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("result");
    let data = result();
    let options = CsvOptions::default();
    write_result_file(&path, &data, &plain(ResultFormat::Json, &options), || false, |_| {}).unwrap();
    let actual: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(&crate::export::render_json(&data.columns, &data.rows)).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(actual[0]["id"], "\\x00ff");
    let before = std::fs::read(&path).unwrap();
    let cancel = std::cell::Cell::new(false);
    let error = write_result_file(
        &path,
        &data,
        &plain(ResultFormat::Csv, &options),
        || cancel.get(),
        |_| cancel.set(true),
    )
    .unwrap_err();
    assert!(error.is_cancelled(), "{error:?}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn safe_csv_preserves_numbers_and_raw_mode_preserves_text() {
    let data = result();
    let safe = render_csv(&data.columns, &data.rows, &CsvOptions::default());
    assert!(safe.contains("\"'=1+1\""));
    assert!(safe.contains(",-42\n"));
    let raw = render_csv(
        &data.columns,
        &data.rows,
        &CsvOptions {
            sanitize_formulas: false,
            ..Default::default()
        },
    );
    assert!(raw.contains(",=1+1,-42\n"));
}

#[test]
fn streamed_sqlite_any_csv_preserves_runtime_value_tags() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sqlite-any.csv");
    let data = QueryResult {
        columns: vec![ColumnInfo {
            data_type: "ANY".into(),
            ..column("value")
        }],
        rows: vec![
            vec![Value::Int(42)],
            vec![Value::Float(1.5)],
            vec![Value::Text(String::new())],
            vec![Value::Null],
            vec![Value::Bytes(vec![0, 255])],
        ]
        .into(),
        truncated: false,
    };
    let options = CsvOptions {
        null_to_empty: false,
        null_marker: Some("\\N".into()),
        ..CsvOptions::default()
    };
    write_result_file(&path, &data, &plain(ResultFormat::Csv, &options), || false, |_| {}).unwrap();
    let csv = std::fs::read_to_string(path).unwrap();
    assert!(csv.contains("bookie:sqlite-any:v1:integer:42"));
    assert!(csv.contains("bookie:sqlite-any:v1:real:1.5"));
    assert!(csv.contains("bookie:sqlite-any:v1:text:"));
    assert!(csv.contains("\\N\n"));
    assert!(csv.contains("bookie:sqlite-any:v1:blob:00ff"));
}

#[test]
fn streamed_sqlite_csv_escapes_tag_like_text_in_declared_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("text.csv");
    let data = QueryResult {
        columns: vec![ColumnInfo {
            data_type: "TEXT".into(),
            ..column("value")
        }],
        rows: vec![vec![Value::Text("bookie:sqlite-any:v1:integer:42".into())]].into(),
        truncated: false,
    };
    let options = CsvOptions {
        preserve_sqlite_result_types: true,
        ..CsvOptions::default()
    };
    write_result_file(&path, &data, &plain(ResultFormat::Csv, &options), || false, |_| {}).unwrap();
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "value\nbookie:sqlite-any:v1:text:bookie:sqlite-any:v1:integer:42\n"
    );
}

#[test]
fn sqlite_workbook_escapes_tag_like_text_in_declared_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("text.xlsx");
    let data = QueryResult {
        columns: vec![ColumnInfo {
            data_type: "TEXT".into(),
            ..column("value")
        }],
        rows: vec![vec![Value::Text("bookie:sqlite-any:v1:integer:42".into())]].into(),
        truncated: false,
    };
    let options = CsvOptions {
        preserve_sqlite_result_types: true,
        ..CsvOptions::default()
    };
    write_result_file(&path, &data, &plain(ResultFormat::Xlsx, &options), || false, |_| {}).unwrap();
    let (_, strings) = workbook_parts(std::fs::read(path).unwrap());
    assert!(strings.contains("bookie:sqlite-any:v1:text:bookie:sqlite-any:v1:integer:42"));
}

#[test]
fn a_streamed_markdown_file_matches_the_clipboard_renderer() {
    let data = result();
    let expected = format!("{}\n", crate::export::render_markdown(&data.columns, &data.rows));
    assert_eq!(exported(ResultFormat::Markdown), expected);
}

#[test]
fn a_streamed_html_file_is_a_complete_document() {
    let html = exported(ResultFormat::Html);
    assert!(html.starts_with("<!DOCTYPE html>"), "{html}");
    assert!(html.trim_end().ends_with("</html>"), "{html}");
    assert!(html.contains("<td>=1+1</td>"), "{html}");
}

#[test]
fn a_streamed_xml_file_declares_its_encoding_and_closes_its_root() {
    let xml = exported(ResultFormat::Xml);
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"), "{xml}");
    assert!(xml.contains("<id>\\x00ff</id>"), "{xml}");
    assert!(xml.trim_end().ends_with("</rows>"), "{xml}");
}

#[test]
fn a_sql_export_without_a_table_is_refused_before_the_destination_is_touched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("result");
    let options = CsvOptions::default();
    let error = write_result_file(&path, &result(), &plain(ResultFormat::Sql, &options), || false, |_| {}).unwrap_err();
    assert!(matches!(error, ExportError::MissingSqlTarget), "{error:?}");
    assert!(!path.exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn a_sql_export_names_the_table_the_rows_came_from() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("result");
    let options = CsvOptions::default();
    let export = ResultExport {
        format: ResultFormat::Sql,
        csv: &options,
        sql: Some(SqlTarget {
            driver_id: "postgres",
            schema: Some("public"),
            table: "people",
        }),
    };
    let data = result();
    write_result_file(&path, &data, &export, || false, |_| {}).unwrap();
    let sql = std::fs::read_to_string(&path).unwrap();
    assert!(sql.contains("decode('00ff', 'hex')"));
    assert!(
        sql.starts_with("INSERT INTO \"public\".\"people\" (\"id\", \"id\", \"id_2\")"),
        "{sql}"
    );
}

#[test]
fn a_sql_export_with_undecodable_data_preserves_the_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("result");
    std::fs::write(&path, "previous export").unwrap();
    let options = CsvOptions::default();
    let export = ResultExport {
        format: ResultFormat::Sql,
        csv: &options,
        sql: Some(SqlTarget {
            driver_id: "postgres",
            schema: None,
            table: "people",
        }),
    };
    let mut data = result();
    data.rows[0][0] = Value::Undecodable("NUMERIC".into());
    let error = write_result_file(&path, &data, &export, || false, |_| {}).unwrap_err();
    assert!(matches!(
        error,
        ExportError::Statement(crate::sql_dialect::BuildSqlError::UnrepresentableValue { .. })
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "previous export");
}

#[test]
fn an_excel_export_over_the_row_limit_is_refused_before_the_destination_is_touched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("result");
    let options = CsvOptions::default();
    let oversized = QueryResult {
        columns: ["id"].map(column).to_vec(),
        rows: vec![Vec::new(); crate::export::MAX_WORKBOOK_ROWS + 1].into(),
        truncated: false,
    };
    let error = write_result_file(
        &path,
        &oversized,
        &plain(ResultFormat::Xlsx, &options),
        || false,
        |_| {},
    )
    .unwrap_err();
    assert!(
        matches!(error, ExportError::WorkbookTooLarge { limit, rows }
            if limit == crate::export::MAX_WORKBOOK_ROWS && rows == crate::export::MAX_WORKBOOK_ROWS + 1),
        "{error:?}"
    );
    assert!(!path.exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn an_excel_export_publishes_a_complete_workbook() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("result");
    let options = CsvOptions::default();
    write_result_file(&path, &result(), &plain(ResultFormat::Xlsx, &options), || false, |_| {}).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[..2], b"PK");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn every_format_stops_at_the_first_cancelled_row_without_touching_the_destination() {
    let options = CsvOptions::default();
    for format in [
        ResultFormat::Csv,
        ResultFormat::Json,
        ResultFormat::JsonLines,
        ResultFormat::Markdown,
        ResultFormat::Html,
        ResultFormat::Xml,
        ResultFormat::Xlsx,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("result");
        let error = write_result_file(&path, &result(), &plain(format, &options), || true, |_| {}).unwrap_err();
        assert!(error.is_cancelled(), "{format:?}");
        assert!(!path.exists(), "{format:?}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "{format:?}");
    }
}

#[test]
fn json_lines_files_hold_one_object_per_line_with_the_same_values_as_json() {
    let data = QueryResult {
        columns: ["id", "name"].map(column).to_vec(),
        rows: vec![
            vec![Value::Int(1), Value::Text("a\nb".into())],
            vec![Value::Int(2), Value::Null],
        ]
        .into(),
        truncated: false,
    };
    let lines = String::from_utf8(exported_result(&data, ResultFormat::JsonLines)).unwrap();
    assert!(lines.ends_with('\n'));
    let parsed: Vec<serde_json::Value> = lines.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let array: serde_json::Value = serde_json::from_slice(&exported_result(&data, ResultFormat::Json)).unwrap();
    assert_eq!(serde_json::Value::Array(parsed), array);
    assert_eq!(lines.lines().count(), 2);
}

#[test]
fn json_lines_of_an_empty_result_is_an_empty_file() {
    let data = QueryResult {
        columns: ["id"].map(column).to_vec(),
        rows: Vec::new().into(),
        truncated: false,
    };
    assert!(exported_result(&data, ResultFormat::JsonLines).is_empty());
}
