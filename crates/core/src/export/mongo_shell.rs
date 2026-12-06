use std::{collections::HashSet, io::Write};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::DateTime;
use serde::ser::SerializeMap;

use super::error::ExportError;
use super::file::ResultWriter;
use super::paged::{PagedFileOptions, write_paged_file_with_writer};
use crate::query::{ColumnInfo, Value};

const MAX_MONGO_INSERT_ROWS: usize = 1_000;
const MAX_MONGO_INSERT_BYTES: usize = 32 * 1024 * 1024;

pub struct MongoShellTarget<'a> {
    pub collection: &'a str,
}

pub fn write_mongo_shell_paged_file_no_replace(
    path: &std::path::Path,
    columns: &[ColumnInfo],
    target: &MongoShellTarget<'_>,
    next_page: impl FnMut() -> Result<Option<super::paged::RowPage>, ExportError>,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(usize),
) -> Result<(), ExportError> {
    let writer = Box::new(MongoShellWriter::new(target)?);
    write_paged_file_with_writer(
        path,
        columns,
        writer,
        next_page,
        cancelled,
        progress,
        PagedFileOptions {
            no_replace: true,
            csv_options: None,
        },
    )
}

struct MongoShellWriter {
    collection: String,
    columns: Vec<ColumnInfo>,
    documents: Vec<String>,
    chunk_bytes: usize,
    chunks: usize,
}

impl MongoShellWriter {
    fn new(target: &MongoShellTarget<'_>) -> Result<Self, ExportError> {
        if target.collection.trim().is_empty() || target.collection.contains('\0') {
            return Err(ExportError::InvalidMongoShellTarget);
        }
        Ok(Self {
            collection: target.collection.to_string(),
            columns: Vec::new(),
            documents: Vec::new(),
            chunk_bytes: 2,
            chunks: 0,
        })
    }

    fn append_document(&mut self, document: String, row: usize, output: &mut dyn Write) -> Result<(), ExportError> {
        let encoded_bytes = escaped_js_string_len(&document);
        if encoded_bytes.saturating_add(2) > MAX_MONGO_INSERT_BYTES {
            return Err(ExportError::MongoShellDocumentTooLarge {
                row: row.saturating_add(1),
                limit: MAX_MONGO_INSERT_BYTES,
            });
        }
        let separator = usize::from(!self.documents.is_empty());
        let exceeds_rows = self.documents.len() >= MAX_MONGO_INSERT_ROWS;
        let exceeds_bytes =
            self.chunk_bytes.saturating_add(separator).saturating_add(encoded_bytes) > MAX_MONGO_INSERT_BYTES;
        if !self.documents.is_empty() && (exceeds_rows || exceeds_bytes) {
            self.flush(output)?;
        }
        self.chunk_bytes = self.chunk_bytes.saturating_add(usize::from(!self.documents.is_empty()));
        self.chunk_bytes = self.chunk_bytes.saturating_add(encoded_bytes);
        self.documents.push(document);
        Ok(())
    }

    fn flush(&mut self, output: &mut dyn Write) -> Result<(), ExportError> {
        if self.documents.is_empty() {
            return Ok(());
        }
        if self.chunks > 0 {
            output.write_all(b"\n")?;
        }
        output.write_all(b"db.getCollection(")?;
        write_js_string(output, &self.collection)?;
        output.write_all(b").insertMany(EJSON.parse(")?;
        let mut payload = String::with_capacity(self.documents.iter().map(String::len).sum::<usize>() + 2);
        payload.push('[');
        for (index, document) in self.documents.iter().enumerate() {
            if index > 0 {
                payload.push(',');
            }
            payload.push_str(document);
        }
        payload.push(']');
        write_js_string(output, &payload)?;
        output.write_all(b", { relaxed: false }));")?;
        self.documents.clear();
        self.chunk_bytes = 2;
        self.chunks = self.chunks.saturating_add(1);
        Ok(())
    }
}

impl ResultWriter for MongoShellWriter {
    fn begin(&mut self, _output: &mut dyn Write, columns: &[ColumnInfo]) -> Result<(), ExportError> {
        let mut names = HashSet::with_capacity(columns.len());
        if columns.iter().any(|column| !names.insert(column.name.as_str())) {
            return Err(ExportError::MongoShellDuplicateColumn);
        }
        self.columns = columns.to_vec();
        Ok(())
    }

    fn write_row(&mut self, output: &mut dyn Write, index: usize, row: &[Value]) -> Result<(), ExportError> {
        let mut fields = Vec::with_capacity(row.len());
        for (column_index, (column, value)) in self.columns.iter().zip(row).enumerate() {
            let Some(value) = mongo_value(value, &column.data_type).map_err(|()| ExportError::MongoShellValue {
                row: index.saturating_add(1),
                column: column_index.saturating_add(1),
            })?
            else {
                continue;
            };
            fields.push((column.name.clone(), value));
        }
        let document = EjsonDocument(fields);
        let encoded = serde_json::to_string(&document).map_err(|_| ExportError::MongoShellEncode)?;
        self.append_document(encoded, index, output)
    }

    fn finish(&mut self, output: &mut (dyn Write + Send)) -> Result<(), ExportError> {
        self.flush(output)
    }
}

struct EjsonDocument(Vec<(String, serde_json::Value)>);

impl serde::Serialize for EjsonDocument {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, value) in &self.0 {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

fn mongo_value(value: &Value, data_type: &str) -> Result<Option<serde_json::Value>, ()> {
    if value.is_missing_field() {
        return Ok(None);
    }
    Ok(Some(match (value, data_type) {
        (Value::Null, _) => serde_json::Value::Null,
        (Value::Bool(value), "bool") => serde_json::Value::Bool(*value),
        (Value::Int(value), "int") => {
            let value = i32::try_from(*value).map_err(|_| ())?;
            serde_json::json!({"$numberInt": value.to_string()})
        }
        (Value::Int(value), "long") => serde_json::json!({"$numberLong": value.to_string()}),
        (Value::Float(value), "double") => serde_json::json!({"$numberDouble": double_ejson(*value)}),
        (Value::Text(value), "string") => serde_json::Value::String(value.clone()),
        (Value::Text(value), "date") => date_ejson(value)?,
        (Value::Text(value), "decimal") => serde_json::json!({"$numberDecimal": value}),
        (Value::Decimal(value), "decimal") => serde_json::json!({"$numberDecimal": value.to_string()}),
        (Value::Bytes(value), "binData-subtype-00") => serde_json::json!({
            "$binary": {
                "base64": STANDARD.encode(value),
                "subType": "00"
            }
        }),
        (Value::Json(value), data_type) if supports_ejson_type(data_type) => value.as_ref().clone(),
        _ => return Err(()),
    }))
}

fn supports_ejson_type(data_type: &str) -> bool {
    matches!(
        data_type,
        "mixed"
            | "ObjectId"
            | "date"
            | "object"
            | "array"
            | "decimal"
            | "regex"
            | "javascript"
            | "javascriptwithscope"
            | "bsonTimestamp"
            | "symbol"
            | "undefined"
            | "dbpointer"
            | "minkey"
            | "maxkey"
    ) || data_type.starts_with("binData-subtype-")
}

fn date_ejson(value: &str) -> Result<serde_json::Value, ()> {
    let date = DateTime::parse_from_rfc3339(value).map_err(|_| ())?;
    if date.timestamp_subsec_nanos() % 1_000_000 != 0 {
        return Err(());
    }
    Ok(serde_json::json!({
        "$date": {
            "$numberLong": date.timestamp_millis().to_string()
        }
    }))
}

fn double_ejson(value: f64) -> String {
    if value.is_nan() {
        "NaN".into()
    } else if value == f64::INFINITY {
        "Infinity".into()
    } else if value == f64::NEG_INFINITY {
        "-Infinity".into()
    } else if value == 0.0 && value.is_sign_negative() {
        "-0.0".into()
    } else {
        format!("{value:?}")
    }
}

fn escaped_js_string_len(value: &str) -> usize {
    value.chars().fold(0usize, |total, character| {
        total.saturating_add(match character {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{0008}' | '\u{000c}' => 2,
            '\u{2028}' | '\u{2029}' => 6,
            '\u{0000}'..='\u{001f}' => 6,
            _ => character.len_utf8(),
        })
    })
}

fn write_js_string(output: &mut dyn Write, value: &str) -> Result<(), ExportError> {
    output.write_all(b"\"")?;
    for character in value.chars() {
        match character {
            '"' => output.write_all(b"\\\"")?,
            '\\' => output.write_all(b"\\\\")?,
            '\n' => output.write_all(b"\\n")?,
            '\r' => output.write_all(b"\\r")?,
            '\t' => output.write_all(b"\\t")?,
            '\u{0008}' => output.write_all(b"\\b")?,
            '\u{000c}' => output.write_all(b"\\f")?,
            '\u{2028}' => output.write_all(b"\\u2028")?,
            '\u{2029}' => output.write_all(b"\\u2029")?,
            '\u{0000}'..='\u{001f}' => write!(output, "\\u{:04x}", character as u32)?,
            _ => {
                let mut bytes = [0; 4];
                output.write_all(character.encode_utf8(&mut bytes).as_bytes())?;
            }
        }
    }
    output.write_all(b"\"")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::export::test_support::column;
    use crate::export::{MongoShellTarget, write_mongo_shell_paged_file_no_replace};

    fn column_as(name: &str, data_type: &str) -> ColumnInfo {
        let mut column = column(name);
        column.data_type = data_type.into();
        column
    }

    fn export(
        path: &std::path::Path,
        columns: &[ColumnInfo],
        rows: Vec<Vec<Value>>,
        collection: &str,
    ) -> Result<(), ExportError> {
        let target = MongoShellTarget { collection };
        let mut pages = VecDeque::from([Ok(Some(rows)), Ok(None)]);
        write_mongo_shell_paged_file_no_replace(
            path,
            columns,
            &target,
            move || pages.pop_front().unwrap_or(Ok(None)),
            || false,
            |_| {},
        )
    }

    #[test]
    fn canonical_ejson_replays_scalar_and_nested_bson_types_in_mongosh() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        let columns = [
            column_as("i32", "int"),
            column_as("i64", "long"),
            column_as("object_id", "ObjectId"),
            column_as("date", "date"),
            column_as("decimal", "decimal"),
            column_as("binary", "binData-subtype-00"),
            column_as("document", "object"),
            column_as("missing", "mixed"),
        ];
        let row = vec![
            Value::Int(7),
            Value::Int(9_007_199_254_740_993),
            Value::Json(Box::new(serde_json::json!({"$oid": "0123456789abcdef01234567"}))),
            Value::Text("2026-01-02T03:04:05.123Z".into()),
            Value::Text("12345678901234567890.1234567890123".into()),
            Value::Bytes(vec![0, 255, 65]),
            Value::Json(Box::new(serde_json::json!({"nested": {"$numberLong": "42"}}))),
            Value::Undecodable(Value::MISSING_FIELD.into()),
        ];

        export(&path, &columns, vec![row], "people").unwrap();

        let script = std::fs::read_to_string(path).unwrap();
        assert!(
            script.contains("db.getCollection(\"people\").insertMany(EJSON.parse("),
            "{script}"
        );
        assert!(script.contains(", { relaxed: false }));"), "{script}");
        assert!(script.contains("\\\"$numberInt\\\":\\\"7\\\""), "{script}");
        assert!(
            script.contains("\\\"$numberLong\\\":\\\"9007199254740993\\\""),
            "{script}"
        );
        assert!(
            script.contains("\\\"$oid\\\":\\\"0123456789abcdef01234567\\\""),
            "{script}"
        );
        assert!(
            script.contains("\\\"$numberDecimal\\\":\\\"12345678901234567890.1234567890123\\\""),
            "{script}"
        );
        assert!(script.contains("\\\"$binary\\\""), "{script}");
        assert!(script.contains("\\\"nested\\\""), "{script}");
        assert!(!script.contains("\\\"missing\\\""), "{script}");
    }

    #[test]
    fn mixed_metadata_refuses_values_that_no_longer_carry_their_bson_type() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        std::fs::write(&path, "previous export").unwrap();

        let result = export(
            &path,
            &[column_as("value", "mixed")],
            vec![vec![Value::Int(7)]],
            "people",
        );

        assert!(matches!(result, Err(ExportError::MongoShellValue { .. })));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "previous export");
    }

    #[test]
    fn explicit_null_is_kept_and_a_missing_field_is_omitted() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        let columns = [column_as("_id", "int"), column_as("optional", "mixed")];
        let rows = vec![
            vec![Value::Int(1), Value::Json(Box::new(serde_json::Value::Null))],
            vec![Value::Int(2), Value::Undecodable(Value::MISSING_FIELD.into())],
        ];

        export(&path, &columns, rows, "people").unwrap();

        let script = std::fs::read_to_string(path).unwrap();
        assert!(script.contains("\\\"optional\\\":null"), "{script}");
        assert!(
            script.contains("\\\"_id\\\":{\\\"$numberInt\\\":\\\"2\\\"}"),
            "{script}"
        );
        assert_eq!(script.matches("insertMany(").count(), 1);
    }

    #[test]
    fn duplicate_column_names_refuse_mongo_documents_without_publishing_output() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        let columns = [column_as("value", "string"), column_as("value", "string")];

        let result = export(
            &path,
            &columns,
            vec![vec![Value::Text("first".into()), Value::Text("second".into())]],
            "people",
        );

        assert!(
            matches!(result, Err(ExportError::MongoShellDuplicateColumn)),
            "{result:?}"
        );
        assert!(!path.exists());
    }

    #[test]
    fn shell_double_encoding_keeps_negative_zero_and_non_finite_values() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        let rows = vec![
            vec![Value::Float(-0.0)],
            vec![Value::Float(f64::NAN)],
            vec![Value::Float(f64::INFINITY)],
            vec![Value::Float(f64::NEG_INFINITY)],
        ];

        export(&path, &[column_as("value", "double")], rows, "numbers").unwrap();

        let script = std::fs::read_to_string(path).unwrap();
        assert!(script.contains("\\\"$numberDouble\\\":\\\"-0.0\\\""), "{script}");
        assert!(script.contains("\\\"$numberDouble\\\":\\\"NaN\\\""), "{script}");
        assert!(script.contains("\\\"$numberDouble\\\":\\\"Infinity\\\""), "{script}");
        assert!(script.contains("\\\"$numberDouble\\\":\\\"-Infinity\\\""), "{script}");
    }

    #[test]
    fn collection_and_document_text_cannot_escape_the_shell_string_literal() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        let collection = "safe\"); db.getCollection(\"other\")//";
        let value = "line\n\u{2028} \"; db.dropDatabase(); //";
        export(
            &path,
            &[column_as("value", "string")],
            vec![vec![Value::Text(value.into())]],
            collection,
        )
        .unwrap();

        let script = std::fs::read_to_string(path).unwrap();
        assert!(script.contains("\\u2028"), "{script}");
        assert!(script.starts_with("db.getCollection(\"safe\\\"); db.getCollection(\\\"other\\\")//\")"));
        assert!(script.contains("\\n"), "{script}");
    }

    #[test]
    fn row_limit_starts_a_new_insert_many_call() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        let rows = (0..=MAX_MONGO_INSERT_ROWS)
            .map(|value| vec![Value::Int(value as i64)])
            .collect();

        export(&path, &[column_as("value", "int")], rows, "numbers").unwrap();

        let script = std::fs::read_to_string(path).unwrap();
        assert_eq!(script.matches("insertMany(").count(), 2);
    }

    #[test]
    fn a_single_oversized_document_does_not_replace_an_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        std::fs::write(&path, "previous export").unwrap();
        let value = "x".repeat(MAX_MONGO_INSERT_BYTES + 1);

        let result = export(
            &path,
            &[column_as("value", "string")],
            vec![vec![Value::Text(value)]],
            "numbers",
        );

        assert!(matches!(result, Err(ExportError::MongoShellDocumentTooLarge { .. })));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "previous export");
    }

    #[test]
    fn a_later_page_value_that_does_not_match_the_declared_column_type_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        let target = MongoShellTarget { collection: "orders" };
        let mut pages = VecDeque::from([
            Ok(Some(vec![vec![Value::Text("first".into())]])),
            Ok(Some(vec![vec![Value::Json(
                serde_json::json!({"$numberInt": "2"}).into(),
            )]])),
            Ok(None),
        ]);

        let result = write_mongo_shell_paged_file_no_replace(
            &path,
            &[column_as("value", "string")],
            &target,
            move || pages.pop_front().unwrap_or(Ok(None)),
            || false,
            |_| {},
        );

        assert!(
            matches!(result, Err(ExportError::MongoShellValue { row: 2, column: 1 })),
            "{result:?}"
        );
        assert!(!path.exists());
    }
}
