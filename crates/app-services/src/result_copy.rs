use std::io::{self, Write};

use bookie_core::export::{
    CsvOptions, render_csv, render_in_clause, render_json, render_json_lines, render_markdown, render_text_table,
    render_tsv, write_tsv,
};
use bookie_core::sql_dialect::qualified_table;
use bookie_core::sql_literal::{
    build_delete_literal, build_insert_literal, build_update_literal, build_upsert_literal, primary_key_is_unique,
    primary_key_predicate, render_sql_literal,
};
use bookie_core::{ColumnInfo, QueryRowSet, TableInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyFormat {
    Csv,
    Json,
    Markdown,
    InList,
    Insert,
    JsonLines,
    Update,
    Delete,
    Select,
    Upsert,
    Values,
    WhereClause,
    TextTable,
}

pub struct CopyContext<'a> {
    pub columns: &'a [ColumnInfo],
    pub driver_id: &'a str,
    pub target: Option<TableInfo>,
    pub column: usize,
}

#[derive(Debug)]
pub struct Copied {
    pub text: String,
    pub note: Option<String>,
}

pub fn render<R: QueryRowSet + ?Sized>(
    format: CopyFormat,
    context: &CopyContext<'_>,
    rows: &R,
) -> Result<Copied, String> {
    render_with(format, context, rows, &CsvOptions::default())
}

pub const MAX_COPY_BYTES: usize = 16 * 1024 * 1024;

fn too_large() -> String {
    format!(
        "The copy would be over {} MiB. Select fewer rows",
        MAX_COPY_BYTES / (1024 * 1024)
    )
}

pub fn render_with<R: QueryRowSet + ?Sized>(
    format: CopyFormat,
    context: &CopyContext<'_>,
    rows: &R,
    csv: &CsvOptions,
) -> Result<Copied, String> {
    if payload_exceeds(rows, MAX_COPY_BYTES) {
        return Err(too_large());
    }
    let copied = render_unbounded(format, context, rows, csv)?;
    if copied.text.len() > MAX_COPY_BYTES {
        return Err(too_large());
    }
    Ok(copied)
}

fn payload_exceeds<R: QueryRowSet + ?Sized>(rows: &R, limit: usize) -> bool {
    let mut total = 0usize;
    for value in (0..rows.row_count()).filter_map(|index| rows.row(index)).flatten() {
        total = total.saturating_add(match value {
            bookie_core::Value::Text(text) | bookie_core::Value::JsonText(text) => text.len(),
            bookie_core::Value::Bytes(bytes) | bookie_core::Value::TextBytes(bytes) => bytes.len(),
            bookie_core::Value::Json(json) => {
                let mut counter = ByteCounter(0);
                let _ = serde_json::to_writer(&mut counter, json);
                counter.0
            }
            _ => 0,
        });
        if total > limit {
            return true;
        }
    }
    false
}

struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn render_unbounded<R: QueryRowSet + ?Sized>(
    format: CopyFormat,
    context: &CopyContext<'_>,
    rows: &R,
    csv: &CsvOptions,
) -> Result<Copied, String> {
    let infos = context.columns;
    let plain = |text: String| Copied { text, note: None };
    match format {
        CopyFormat::Csv => Ok(plain(render_csv(infos, rows, csv))),
        CopyFormat::Json => Ok(plain(render_json(infos, rows))),
        CopyFormat::Markdown => Ok(plain(render_markdown(infos, rows))),
        CopyFormat::JsonLines => Ok(plain(render_json_lines(infos, rows).trim_end().to_string())),
        CopyFormat::Update | CopyFormat::Delete | CopyFormat::Select => keyed_statements(format, context, rows),
        CopyFormat::Values => values_list(context, rows),
        CopyFormat::WhereClause => where_clause(context, rows),
        CopyFormat::TextTable => Ok(plain(render_text_table(infos, rows))),
        CopyFormat::InList => {
            let list = render_in_clause(context.driver_id, rows, context.column);
            if list.sql.is_empty() {
                return Err("no value in this column can be written as a SQL literal".into());
            }
            let note = (list.skipped > 0).then(|| format!("{} values left out", list.skipped));
            Ok(Copied { text: list.sql, note })
        }
        CopyFormat::Insert | CopyFormat::Upsert => {
            let target = context.target.as_ref().ok_or("no table target is available")?;
            let mut statements = Vec::with_capacity(rows.row_count());
            let mut bytes = 0;
            for index in 0..rows.row_count() {
                let row = rows.row(index).ok_or("a selected row is no longer available")?;
                let schema = target.schema.as_deref();
                let statement = if format == CopyFormat::Upsert {
                    build_upsert_literal(context.driver_id, schema, &target.name, infos, row)
                        .map_err(|error| error.to_string())?
                } else {
                    build_insert_literal(context.driver_id, schema, &target.name, infos, row)
                        .map_err(|error| error.to_string())?
                };
                bytes += statement.len() + 1;
                if bytes > MAX_COPY_BYTES {
                    return Err(too_large());
                }
                statements.push(statement);
            }
            Ok(plain(statements.join("\n")))
        }
    }
}

fn keyed_statements<R: QueryRowSet + ?Sized>(
    format: CopyFormat,
    context: &CopyContext<'_>,
    rows: &R,
) -> Result<Copied, String> {
    let target = context.target.as_ref().ok_or("no table target is available")?;
    if !context.columns.iter().any(|column| column.primary_key) {
        return Err("this table has no primary key to identify the rows".into());
    }
    if !primary_key_is_unique(context.driver_id) {
        return Err(
            "this engine's primary key does not make rows unique, so a keyed statement could match other rows".into(),
        );
    }
    let mut statements = Vec::with_capacity(rows.row_count());
    let mut bytes = 0;
    for index in 0..rows.row_count() {
        let row = rows.row(index).ok_or("a selected row is no longer available")?;
        let built = match format {
            CopyFormat::Update => build_update_literal(
                context.driver_id,
                target.schema.as_deref(),
                &target.name,
                context.columns,
                row,
            ),
            CopyFormat::Delete => build_delete_literal(
                context.driver_id,
                target.schema.as_deref(),
                &target.name,
                context.columns,
                row,
            ),
            CopyFormat::Select => primary_key_predicate(context.driver_id, context.columns, row).map(|predicate| {
                let table = qualified_table(context.driver_id, target.schema.as_deref(), &target.name);
                format!("SELECT * FROM {table} WHERE {predicate};")
            }),
            _ => return Err("this copy format does not produce keyed statements".into()),
        };
        let statement = built.map_err(|error| error.to_string())?;
        bytes += statement.len() + 1;
        if bytes > MAX_COPY_BYTES {
            return Err(too_large());
        }
        statements.push(statement);
    }
    Ok(Copied {
        text: statements.join("\n"),
        note: None,
    })
}

fn where_clause<R: QueryRowSet + ?Sized>(context: &CopyContext<'_>, rows: &R) -> Result<Copied, String> {
    if !context.columns.iter().any(|column| column.primary_key) {
        return Err("this table has no primary key to identify the rows".into());
    }
    if !primary_key_is_unique(context.driver_id) {
        return Err(
            "this engine's primary key does not make rows unique, so the condition could match other rows".into(),
        );
    }
    let mut terms = Vec::with_capacity(rows.row_count());
    for index in 0..rows.row_count() {
        let row = rows.row(index).ok_or("a selected row is no longer available")?;
        let predicate =
            primary_key_predicate(context.driver_id, context.columns, row).map_err(|error| error.to_string())?;
        terms.push(if rows.row_count() > 1 {
            format!("({predicate})")
        } else {
            predicate
        });
    }
    Ok(Copied {
        text: terms.join(" OR "),
        note: None,
    })
}

fn values_list<R: QueryRowSet + ?Sized>(context: &CopyContext<'_>, rows: &R) -> Result<Copied, String> {
    let mut tuples = Vec::with_capacity(rows.row_count());
    for index in 0..rows.row_count() {
        let row = rows.row(index).ok_or("a selected row is no longer available")?;
        let literals: Result<Vec<String>, String> = row
            .iter()
            .map(|value| render_sql_literal(context.driver_id, value).map_err(|error| error.to_string()))
            .collect();
        tuples.push(format!("({})", literals?.join(", ")));
    }
    Ok(Copied {
        text: tuples.join(",\n"),
        note: None,
    })
}

pub fn tsv<R: QueryRowSet + ?Sized>(columns: &[ColumnInfo], rows: &R, with_headers: bool) -> String {
    render_tsv(columns, rows, with_headers)
}

pub fn clipboard_tsv<R: QueryRowSet + ?Sized>(
    columns: &[ColumnInfo],
    rows: &R,
    with_headers: bool,
) -> Result<String, String> {
    let mut output = ClipboardBytes::default();
    write_tsv(&mut output, columns, rows, with_headers).map_err(|error| error.to_string())?;
    String::from_utf8(output.0).map_err(|error| error.to_string())
}

pub fn clipboard_tsv_cancellable<R: QueryRowSet + ?Sized>(
    columns: &[ColumnInfo],
    rows: &R,
    with_headers: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<String, String> {
    if cancelled() {
        return Err("Canceled the copy".into());
    }
    let mut output = ClipboardBytes::default();
    let result = {
        let mut writer = CancellationWriter {
            output: &mut output,
            cancelled,
        };
        write_tsv(&mut writer, columns, rows, with_headers)
    };
    result.map_err(|error| {
        if error.kind() == io::ErrorKind::BrokenPipe {
            "Canceled the copy".to_string()
        } else {
            error.to_string()
        }
    })?;
    if cancelled() {
        return Err("Canceled the copy".into());
    }
    String::from_utf8(output.0).map_err(|error| error.to_string())
}

struct CancellationWriter<'writer, 'cancel, C> {
    output: &'writer mut ClipboardBytes,
    cancelled: &'cancel C,
}

impl<C: Fn() -> bool> Write for CancellationWriter<'_, '_, C> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if (self.cancelled)() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "Canceled the copy"));
        }
        self.output.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

#[derive(Default)]
struct ClipboardBytes(Vec<u8>);

impl Write for ClipboardBytes {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_COPY_BYTES - self.0.len() {
            return Err(io::Error::other(too_large()));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn json_values_count_toward_the_copy_budget_before_rendering() {
        let rows = vec![vec![bookie_core::Value::Json(Box::new(serde_json::json!(
            "x".repeat(1024)
        )))]];
        let rows = bookie_core::QueryRows::from_rows(rows);
        assert!(super::payload_exceeds(&rows, 1024));
        assert!(!super::payload_exceeds(&rows, 2048));
    }
    use super::*;
    use bookie_core::Value;

    #[test]
    fn clipboard_tsv_counts_exact_encoded_bytes_including_header_and_escape() {
        let columns = [info("x")];
        let exact = vec![vec![Value::Text("é".repeat((MAX_COPY_BYTES - 2) / 2))]];
        assert_eq!(clipboard_tsv(&columns, &exact, true).unwrap().len(), MAX_COPY_BYTES);

        let escaped = vec![vec![Value::Text("\"".repeat(MAX_COPY_BYTES / 2))]];
        assert!(clipboard_tsv(&columns, &escaped, false).is_err());
    }

    #[test]
    fn cancellable_clipboard_tsv_stops_when_copy_is_cancelled() {
        let rows = [vec![Value::Text("value".into())]];
        let checks = std::cell::Cell::new(0);
        let cancelled = || {
            let checks_now = checks.get() + 1;
            checks.set(checks_now);
            checks_now == 2
        };
        assert_eq!(
            clipboard_tsv_cancellable(&[info("value")], &rows, false, &cancelled).unwrap_err(),
            "Canceled the copy"
        );
        assert_eq!(checks.get(), 2, "cancellation stops the writer before output");
    }

    fn columns() -> Vec<ColumnInfo> {
        ["id", "name"].into_iter().map(info).collect()
    }

    fn info(name: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: String::new(),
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

    fn rows() -> Vec<Vec<Value>> {
        vec![
            vec![Value::Int(1), Value::Text("O'Brien, Pat".into())],
            vec![Value::Int(2), Value::Null],
        ]
    }

    fn context(columns: &[ColumnInfo]) -> CopyContext<'_> {
        CopyContext {
            columns,
            driver_id: "postgres",
            target: Some(TableInfo {
                schema: Some("public".into()),
                name: "people".into(),
            }),
            column: 1,
        }
    }

    #[test]
    fn csv_quotes_a_comma_and_json_keeps_null() {
        let columns = columns();
        let csv = render(CopyFormat::Csv, &context(&columns), &rows()).unwrap().text;
        assert!(csv.contains("1,\"O'Brien, Pat\""), "{csv}");
        let json = render(CopyFormat::Json, &context(&columns), &rows()).unwrap().text;
        assert!(
            json.contains("\"name\": null") || json.contains("\"name\":null"),
            "{json}"
        );
    }

    #[test]
    fn json_lines_and_values_write_one_row_per_line() {
        let columns = columns();
        let lines = render(CopyFormat::JsonLines, &context(&columns), &rows()).unwrap().text;
        assert_eq!(lines.lines().count(), 2, "{lines}");
        assert!(lines.lines().next().unwrap().starts_with('{'), "{lines}");
        let values = render(CopyFormat::Values, &context(&columns), &rows()).unwrap().text;
        assert_eq!(values, "(1, 'O''Brien, Pat'),\n(2, NULL)");
    }

    #[test]
    fn a_row_that_cannot_be_written_as_sql_says_why_in_words() {
        let columns = columns();
        let mut context = context(&columns);
        context.driver_id = "mongodb";
        let refused = render(CopyFormat::Values, &context, &rows()).unwrap_err();
        assert_eq!(refused, "this engine does not support this SQL literal");
    }

    #[test]
    fn a_where_clause_and_a_text_table_come_from_the_selected_rows() {
        let mut columns = columns();
        assert!(render(CopyFormat::WhereClause, &context(&columns), &rows()).is_err());
        columns[0].primary_key = true;
        let clause = render(CopyFormat::WhereClause, &context(&columns), &rows())
            .unwrap()
            .text;
        assert_eq!(clause, "(\"id\" = 1) OR (\"id\" = 2)");
        let table = render(CopyFormat::TextTable, &context(&columns), &rows()).unwrap().text;
        let lines: Vec<&str> = table.lines().collect();
        assert!(lines[1].starts_with("| id") && lines[1].contains("name"), "{table}");
        assert!(table.contains("O'Brien, Pat"), "{table}");
        assert!(
            table.contains("NULL"),
            "a NULL reads as NULL, not a TSV marker: {table}"
        );
        assert!(!table.contains("\\N"), "{table}");
    }

    #[test]
    fn select_uses_all_key_components_and_refuses_a_missing_key() {
        let mut columns = columns();
        let data = rows();
        assert!(render(CopyFormat::Select, &context(&columns), &data).is_err());
        for column in &mut columns {
            column.primary_key = true;
        }
        let sql = render(CopyFormat::Select, &context(&columns), &data[..1]).unwrap().text;
        assert_eq!(
            sql,
            "SELECT * FROM \"public\".\"people\" WHERE \"id\" = 1 AND \"name\" = 'O''Brien, Pat';"
        );
        assert!(render(CopyFormat::Select, &context(&columns), &data).is_err());
    }

    #[test]
    fn select_quotes_names_for_the_engine_and_refuses_a_null_key() {
        let mut columns = columns();
        columns[0].primary_key = true;
        let data = rows();
        for (driver, table, key) in [("mysql", "`people`", "`id` = 1"), ("mssql", "[people]", "[id] = 1")] {
            let mut context = context(&columns);
            context.driver_id = driver;
            let sql = render(CopyFormat::Select, &context, &data[..1]).unwrap().text;
            assert!(sql.contains(table) && sql.contains(key), "{driver}: {sql}");
        }
        columns[0].primary_key = false;
        columns[1].primary_key = true;
        assert!(render(CopyFormat::Select, &context(&columns), &data[1..]).is_err());
    }

    #[test]
    fn keyed_statements_are_refused_where_the_primary_key_is_not_unique() {
        let mut columns = columns();
        columns[0].primary_key = true;
        for format in [
            CopyFormat::Select,
            CopyFormat::Update,
            CopyFormat::Delete,
            CopyFormat::WhereClause,
        ] {
            let mut context = context(&columns);
            context.driver_id = "clickhouse";
            let refused = render(format, &context, &rows()).unwrap_err();
            assert!(refused.contains("does not make rows unique"), "{format:?}: {refused}");
        }
    }

    #[test]
    fn a_copy_over_the_byte_limit_is_refused_instead_of_built() {
        let columns = columns();
        let big = "x".repeat(MAX_COPY_BYTES / 4);
        let data: Vec<Vec<Value>> = (0..8).map(|i| vec![Value::Int(i), Value::Text(big.clone())]).collect();
        for format in [CopyFormat::Csv, CopyFormat::Insert, CopyFormat::Values] {
            let refused = render(format, &context(&columns), &data).unwrap_err();
            assert!(refused.contains("Select fewer rows"), "{format:?}: {refused}");
        }
        let small: Vec<Vec<Value>> = data[..2].to_vec();
        assert!(render(CopyFormat::Csv, &context(&columns), &small).is_ok());
    }

    #[test]
    fn update_and_delete_need_a_primary_key_and_use_it_in_the_where_clause() {
        let mut columns = columns();
        let refused = render(CopyFormat::Delete, &context(&columns), &rows()).unwrap_err();
        assert!(refused.contains("primary key"), "{refused}");
        columns[0].primary_key = true;
        let delete = render(CopyFormat::Delete, &context(&columns), &rows()).unwrap().text;
        assert_eq!(
            delete.lines().next().unwrap(),
            "DELETE FROM \"public\".\"people\" WHERE \"id\" = 1;"
        );
        let update = render(CopyFormat::Update, &context(&columns), &rows()).unwrap().text;
        assert_eq!(
            update.lines().next().unwrap(),
            "UPDATE \"public\".\"people\" SET \"name\" = 'O''Brien, Pat' WHERE \"id\" = 1;"
        );
    }

    #[test]
    fn markdown_has_a_header_row() {
        let columns = columns();
        let markdown = render(CopyFormat::Markdown, &context(&columns), &rows()).unwrap().text;
        assert!(markdown.starts_with("| id | name |"), "{markdown}");
    }

    #[test]
    fn insert_statements_quote_names_and_double_a_quote_in_text() {
        let columns = columns();
        let copied = render(CopyFormat::Insert, &context(&columns), &rows()).unwrap().text;
        let lines: Vec<&str> = copied.lines().collect();
        assert_eq!(
            lines[0],
            "INSERT INTO \"public\".\"people\" (\"id\", \"name\") VALUES (1, 'O''Brien, Pat');"
        );
        assert_eq!(
            lines[1],
            "INSERT INTO \"public\".\"people\" (\"id\", \"name\") VALUES (2, NULL);"
        );
    }

    #[test]
    fn insert_target_components_keep_dots_inside_each_identifier() {
        let columns = columns();
        let context = CopyContext {
            columns: &columns,
            driver_id: "postgres",
            target: Some(TableInfo {
                schema: Some("schema.with.dot\"quote".into()),
                name: "table.name\"with quote".into(),
            }),
            column: 0,
        };
        let copied = render(CopyFormat::Insert, &context, &rows()).unwrap().text;
        assert!(
            copied.starts_with(
                "INSERT INTO \"schema.with.dot\"\"quote\".\"table.name\"\"with quote\" (\"id\", \"name\") VALUES (1,"
            ),
            "{copied}"
        );
    }

    #[test]
    fn duplicate_names_and_empty_names_keep_their_exact_target_identity() {
        let columns = columns();
        let first = CopyContext {
            columns: &columns,
            driver_id: "postgres",
            target: Some(TableInfo {
                schema: Some("sales".into()),
                name: "orders".into(),
            }),
            column: 0,
        };
        let second = CopyContext {
            columns: &columns,
            driver_id: "postgres",
            target: Some(TableInfo {
                schema: Some("archive".into()),
                name: "orders".into(),
            }),
            column: 0,
        };
        let empty = CopyContext {
            columns: &columns,
            driver_id: "postgres",
            target: Some(TableInfo {
                schema: Some("sales".into()),
                name: String::new(),
            }),
            column: 0,
        };
        assert!(
            render(CopyFormat::Insert, &first, &rows())
                .unwrap()
                .text
                .starts_with("INSERT INTO \"sales\".\"orders\"")
        );
        assert!(
            render(CopyFormat::Insert, &second, &rows())
                .unwrap()
                .text
                .starts_with("INSERT INTO \"archive\".\"orders\"")
        );
        assert!(
            render(CopyFormat::Insert, &empty, &rows())
                .unwrap()
                .text
                .starts_with("INSERT INTO \"sales\".\"\"")
        );
    }

    #[test]
    fn an_in_list_uses_the_chosen_column_and_says_what_it_left_out() {
        let columns = columns();
        let copied = render(CopyFormat::InList, &context(&columns), &rows()).unwrap();
        assert_eq!(copied.text, "('O''Brien, Pat')");
        assert_eq!(copied.note.as_deref(), Some("1 values left out"));
        let none = vec![vec![Value::Int(1), Value::Null]];
        assert!(render(CopyFormat::InList, &context(&columns), &none).is_err());
    }

    #[test]
    fn insert_without_a_structured_target_is_refused() {
        let columns = columns();
        let context = CopyContext {
            columns: &columns,
            driver_id: "postgres",
            target: None,
            column: 0,
        };
        assert!(render(CopyFormat::Insert, &context, &rows()).is_err());
    }

    #[test]
    fn value_honesty_copy_formats_keep_binary_booleans_zoned_time_and_all_null_rows() {
        let columns = ["payload", "flag", "at"].map(info).to_vec();
        let blob: Vec<u8> = (0..=255u8).cycle().take(70_000).collect();
        let hex = blob.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let rows = vec![
            vec![
                Value::Bytes(blob),
                Value::Bool(true),
                Value::TimestampTz("2026-09-27T12:34:56+05:30".parse().unwrap()),
            ],
            vec![Value::Null, Value::Null, Value::Null],
        ];
        let context = context(&columns);
        let csv = render(CopyFormat::Csv, &context, &rows).unwrap().text;
        assert_eq!(
            csv,
            format!("payload,flag,at\n\\x{hex},true,2026-09-27T07:04:56+00:00\n,,\n")
        );
        let json = render(CopyFormat::Json, &context, &rows).unwrap().text;
        assert!(json.contains(&format!("\\x{hex}")), "binary lost in JSON copy");
        assert!(
            json.contains("true") && json.contains("2026-09-27T07:04:56+00:00"),
            "{json}"
        );
        assert_eq!(json.matches("null").count(), 3);
        let markdown = render(CopyFormat::Markdown, &context, &rows).unwrap().text;
        assert!(
            markdown.contains(&format!("&#92;x{hex}")),
            "binary lost in Markdown copy"
        );
        assert!(markdown.contains("2026-09-27T07:04:56+00:00"), "{markdown}");
        let insert = render(CopyFormat::Insert, &context, &rows).unwrap().text;
        let lines: Vec<&str> = insert.lines().collect();
        assert!(
            lines[0].ends_with(&format!(
                "VALUES (decode('{hex}', 'hex'), true, '2026-09-27T07:04:56+00:00');"
            )),
            "{}",
            &lines[0][lines[0].len() - 80..]
        );
        assert!(lines[1].ends_with("VALUES (NULL, NULL, NULL);"), "{}", lines[1]);
        let tsv = tsv(&columns, &rows, false);
        assert!(tsv.starts_with(&format!("\\x{hex}\ttrue\t2026-09-27T07:04:56+00:00\n")));
        assert!(tsv.ends_with("\\N\t\\N\t\\N"));
    }

    #[test]
    fn value_honesty_an_in_list_of_binary_values_says_what_it_left_out() {
        let columns = columns();
        let rows = vec![vec![Value::Bytes(vec![1, 2, 3]), Value::Bytes(vec![4])]];
        let copied = render(CopyFormat::InList, &context(&columns), &rows);
        assert!(copied.is_err());
    }
}
