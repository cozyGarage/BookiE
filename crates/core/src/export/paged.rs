use std::path::Path;

use super::csv::CsvOptions;
use super::error::ExportError;
use super::file::{ResultExport, ResultFormat, validate_row_width, writer_for_in};
use super::value_to_text;
use super::{output_directory, write_atomically_with_mode};
use crate::query::{ColumnInfo, Value};

pub type RowPage = Vec<Vec<Value>>;

fn refuse_marker_collision(row: &[Value], index: usize, options: &CsvOptions) -> Result<(), ExportError> {
    let Some(marker) = options.null_marker.as_deref() else {
        return Ok(());
    };
    if row.iter().any(|value| value_to_text(value).as_deref() == Some(marker)) {
        return Err(ExportError::NullMarkerCollision {
            marker: marker.to_string(),
            row: index + 1,
        });
    }
    Ok(())
}

pub fn write_paged_file(
    path: &Path,
    columns: &[ColumnInfo],
    row_count: usize,
    export: &ResultExport<'_>,
    next_page: impl FnMut() -> Result<Option<RowPage>, ExportError>,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(usize),
) -> Result<(), ExportError> {
    write_paged_file_with_mode(
        path,
        columns,
        row_count,
        (export, false),
        next_page,
        cancelled,
        progress,
    )
}

pub fn write_paged_file_no_replace(
    path: &Path,
    columns: &[ColumnInfo],
    row_count: usize,
    export: &ResultExport<'_>,
    next_page: impl FnMut() -> Result<Option<RowPage>, ExportError>,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(usize),
) -> Result<(), ExportError> {
    write_paged_file_with_mode(path, columns, row_count, (export, true), next_page, cancelled, progress)
}

fn write_paged_file_with_mode(
    path: &Path,
    columns: &[ColumnInfo],
    row_count: usize,
    (export, no_replace): (&ResultExport<'_>, bool),
    next_page: impl FnMut() -> Result<Option<RowPage>, ExportError>,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(usize),
) -> Result<(), ExportError> {
    let check = || {
        if cancelled() {
            Err(ExportError::Cancelled)
        } else {
            Ok(())
        }
    };
    check()?;
    let writer = writer_for_in(export, row_count, output_directory(path))?;
    write_paged_file_with_writer(
        path,
        columns,
        writer,
        next_page,
        cancelled,
        progress,
        PagedFileOptions {
            no_replace,
            csv_options: if matches!(export.format, ResultFormat::Csv) {
                Some(export.csv)
            } else {
                None
            },
        },
    )
}

pub(super) struct PagedFileOptions<'a> {
    pub no_replace: bool,
    pub csv_options: Option<&'a CsvOptions>,
}

pub(super) fn write_paged_file_with_writer(
    path: &Path,
    columns: &[ColumnInfo],
    mut writer: Box<dyn super::file::ResultWriter>,
    mut next_page: impl FnMut() -> Result<Option<RowPage>, ExportError>,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(usize),
    options: PagedFileOptions<'_>,
) -> Result<(), ExportError> {
    let check = || {
        if cancelled() {
            Err(ExportError::Cancelled)
        } else {
            Ok(())
        }
    };
    check()?;
    write_atomically_with_mode(
        path,
        |output| {
            writer.begin(output, columns)?;
            let mut index = 0;
            while let Some(page) = next_page()? {
                for row in &page {
                    check()?;
                    validate_row_width(columns, row, index)?;
                    if let Some(csv) = options.csv_options {
                        refuse_marker_collision(row, index, csv)?;
                    }
                    writer.write_row(output, index, row)?;
                    index += 1;
                    progress(index);
                }
            }
            writer.finish(output)
        },
        check,
        options.no_replace,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::test_support::column;
    use std::cell::Cell;

    #[test]
    fn no_replace_preserves_a_file_created_during_export() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("result.csv");
        let options = CsvOptions::default();
        let export = csv_export(&options);
        let mut emitted = false;
        let result = write_paged_file_no_replace(
            &path,
            &[column("id"), column("label")],
            1,
            &export,
            || {
                if emitted {
                    Ok(None)
                } else {
                    emitted = true;
                    std::fs::write(&path, "other writer").unwrap();
                    Ok(Some(page(1..2)))
                }
            },
            || false,
            |_| {},
        );
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "other writer");
    }

    fn page(range: std::ops::Range<i64>) -> RowPage {
        range
            .map(|n| vec![Value::Int(n), Value::Text(format!("row {n}"))])
            .collect()
    }

    fn csv_export(options: &CsvOptions) -> ResultExport<'_> {
        ResultExport {
            format: ResultFormat::Csv,
            csv: options,
            sql: None,
        }
    }

    fn pages(mut all: Vec<RowPage>) -> impl FnMut() -> Result<Option<RowPage>, ExportError> {
        all.reverse();
        move || Ok(all.pop())
    }

    #[test]
    fn every_page_lands_in_one_file_in_order() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.csv");
        let options = CsvOptions::default();
        let seen = Cell::new(0);
        write_paged_file(
            &path,
            &[column("id"), column("text")],
            5,
            &csv_export(&options),
            pages(vec![page(0..2), page(2..5)]),
            || false,
            |rows| seen.set(rows),
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "id,text");
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[5], "4,row 4");
        assert_eq!(seen.get(), 5);
    }

    #[test]
    fn a_failing_page_publishes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.csv");
        let options = CsvOptions::default();
        let mut served = false;
        let result = write_paged_file(
            &path,
            &[column("id"), column("text")],
            0,
            &csv_export(&options),
            || {
                if served {
                    return Err(ExportError::Source("connection lost".into()));
                }
                served = true;
                Ok(Some(page(0..3)))
            },
            || false,
            |_| {},
        );
        assert!(matches!(result, Err(ExportError::Source(_))));
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_page_row_with_the_wrong_width_is_refused_without_replacing_existing_exports() {
        for (format, extension) in [(ResultFormat::Csv, "csv"), (ResultFormat::Json, "json")] {
            for row in [
                vec![Value::Int(1)],
                vec![Value::Int(1), Value::Text("row 1".into()), Value::Text("late".into())],
            ] {
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join(format!("out.{extension}"));
                std::fs::write(&path, "previous export").unwrap();
                let options = CsvOptions::default();
                let export = ResultExport {
                    format,
                    csv: &options,
                    sql: None,
                };
                let mut pending = Some(row);
                let result = write_paged_file(
                    &path,
                    &[column("id"), column("text")],
                    1,
                    &export,
                    || Ok(pending.take().map(|row| vec![row])),
                    || false,
                    |_| {},
                );

                assert!(matches!(result, Err(ExportError::RowWidthMismatch { .. })));
                assert_eq!(std::fs::read_to_string(&path).unwrap(), "previous export");
            }
        }
    }

    #[test]
    fn cancelling_between_rows_publishes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.csv");
        let options = CsvOptions::default();
        let rows_written = Cell::new(0);
        let result = write_paged_file(
            &path,
            &[column("id"), column("text")],
            0,
            &csv_export(&options),
            pages(vec![page(0..100)]),
            || rows_written.get() >= 10,
            |rows| rows_written.set(rows),
        );
        assert!(matches!(result, Err(ExportError::Cancelled)));
        assert!(!path.exists());
    }

    #[test]
    fn a_value_equal_to_the_null_marker_is_refused_instead_of_written() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.csv");
        let options = CsvOptions {
            null_marker: Some("\\N".into()),
            ..CsvOptions::default()
        };
        let mut rows = page(0..3);
        rows[2][1] = Value::Text("\\N".into());
        let result = write_paged_file(
            &path,
            &[column("id"), column("text")],
            0,
            &csv_export(&options),
            pages(vec![rows]),
            || false,
            |_| {},
        );
        assert!(matches!(result, Err(ExportError::NullMarkerCollision { row: 3, .. })));
        assert!(!path.exists());
    }

    #[test]
    fn json_streams_pages_into_one_valid_document() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("out.json");
        let options = CsvOptions::default();
        let export = ResultExport {
            format: ResultFormat::Json,
            csv: &options,
            sql: None,
        };
        write_paged_file(
            &path,
            &[column("id"), column("text")],
            0,
            &export,
            pages(vec![page(0..2), Vec::new(), page(2..4)]),
            || false,
            |_| {},
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 4);
    }

    #[test]
    fn json_lines_pages_and_materialized_files_preserve_source_text_and_parsed_json() {
        let directory = tempfile::tempdir().unwrap();
        let columns = vec![column("payload")];
        let source = " \n{\"key\": -0, \"key\": 1.00e+09, \"n\": 123456789012345678901234567890}\t ";
        let raw = vec![vec![Value::JsonText(source.into())]];
        let parsed = vec![vec![Value::Json(Box::new(serde_json::json!({"nested": [true, null]})))]];
        let options = CsvOptions::default();
        let export = ResultExport {
            format: ResultFormat::JsonLines,
            csv: &options,
            sql: None,
        };
        let paged = directory.path().join("paged.jsonl");
        write_paged_file(
            &paged,
            &columns,
            2,
            &export,
            pages(vec![raw.clone(), Vec::new(), parsed.clone()]),
            || false,
            |_| {},
        )
        .unwrap();
        let mut rows = raw;
        rows.extend(parsed);
        let result = crate::QueryResult {
            columns,
            rows: rows.into(),
            truncated: false,
        };
        let materialized = directory.path().join("materialized.jsonl");
        crate::export::write_result_file(&materialized, &result, &export, || false, |_| {}).unwrap();
        let text = std::fs::read_to_string(&paged).unwrap();
        assert_eq!(text.as_bytes(), std::fs::read(&materialized).unwrap());
        let lines = text
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            lines,
            [
                serde_json::json!({
                    "payload": {"$bookie": {"type": "json_text", "value": source}}
                }),
                serde_json::json!({
                    "payload": {"$bookie": {"type": "json", "value": {"nested": [true, null]}}}
                })
            ]
        );
    }
}
