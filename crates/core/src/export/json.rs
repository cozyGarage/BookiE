use serde::ser::SerializeMap;
use std::collections::HashSet;
use std::io::{self, Write};

use super::error::ExportError;
use super::file::ResultWriter;
use super::value_to_text;
use crate::query::{ColumnInfo, Value};
use crate::query_rows::QueryRowSet;

pub fn json_field_names(columns: &[ColumnInfo]) -> Vec<String> {
    let mut reserved = columns.iter().map(|column| column.name.clone()).collect::<HashSet<_>>();
    let mut emitted = HashSet::with_capacity(columns.len());
    let mut names = Vec::with_capacity(columns.len());
    for column in columns {
        let mut name = column.name.clone();
        if !emitted.insert(name.clone()) {
            let mut suffix = 2;
            loop {
                let candidate = format!("{}_{suffix}", column.name);
                if !reserved.contains(&candidate) && emitted.insert(candidate.clone()) {
                    name = candidate;
                    break;
                }
                suffix += 1;
            }
            reserved.insert(name.clone());
        }
        names.push(name);
    }
    names
}

pub fn row_to_json(columns: &[ColumnInfo], row: &[Value]) -> serde_json::Value {
    row_to_json_object(&json_field_names(columns), row)
}

pub fn render_row_json(columns: &[ColumnInfo], row: &[Value]) -> String {
    let names = json_field_names(columns);
    let mixed_columns = columns
        .iter()
        .map(|column| column.data_type.eq_ignore_ascii_case("mixed"))
        .collect::<Vec<_>>();
    serde_json::to_string_pretty(&raw_json_object(&names, &mixed_columns, row)).unwrap_or_else(|_| "{}".to_string())
}

pub fn render_json<R: QueryRowSet + ?Sized>(columns: &[ColumnInfo], rows: &R) -> String {
    let names = json_field_names(columns);
    let mixed_columns = columns
        .iter()
        .map(|column| column.data_type.eq_ignore_ascii_case("mixed"))
        .collect::<Vec<_>>();
    let values = (0..rows.row_count())
        .filter_map(|index| rows.row(index))
        .map(|row| raw_json_object(&names, &mixed_columns, row))
        .collect::<Vec<_>>();
    match serde_json::to_string_pretty(&values) {
        Ok(output) => output,
        Err(_) => "[]".to_string(),
    }
}

pub fn render_json_lines<R: QueryRowSet + ?Sized>(columns: &[ColumnInfo], rows: &R) -> String {
    let names = json_field_names(columns);
    let mixed_columns = columns
        .iter()
        .map(|column| column.data_type.eq_ignore_ascii_case("mixed"))
        .collect::<Vec<_>>();
    let mut out = String::new();
    for index in 0..rows.row_count() {
        let Some(row) = rows.row(index) else {
            continue;
        };
        let object = raw_json_object(&names, &mixed_columns, row);
        if let Ok(line) = serde_json::to_string(&object) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

struct RawJsonObject(Vec<(String, JsonExportValue)>);

enum JsonExportValue {
    Value(serde_json::Value),
    Tagged {
        kind: &'static str,
        value: serde_json::Value,
    },
}

impl serde::Serialize for JsonExportValue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Value(value) => serde::Serialize::serialize(value, serializer),
            Self::Tagged { kind, value } => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("$bookie", &TypedJson { kind, value })?;
                map.end()
            }
        }
    }
}

struct TypedJson<'a> {
    kind: &'static str,
    value: &'a serde_json::Value,
}

impl serde::Serialize for TypedJson<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("type", self.kind)?;
        map.serialize_entry("value", self.value)?;
        map.end()
    }
}

impl serde::Serialize for RawJsonObject {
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

fn raw_json_object(names: &[String], mixed_columns: &[bool], row: &[Value]) -> RawJsonObject {
    let mut object = Vec::with_capacity(names.len());
    for (index, name) in names.iter().enumerate() {
        let encoded = match row.get(index) {
            Some(value) => json_export_value(value, mixed_columns.get(index).copied().unwrap_or(false)),
            None => JsonExportValue::Value(serde_json::Value::Null),
        };
        object.push((name.clone(), encoded));
    }
    RawJsonObject(object)
}

fn json_export_value(value: &Value, mixed_column: bool) -> JsonExportValue {
    match value {
        Value::Json(value) if mixed_column && value.is_string() => JsonExportValue::Value(value.as_ref().clone()),
        Value::Json(value) => JsonExportValue::Tagged {
            kind: "json",
            value: value.as_ref().clone(),
        },
        Value::JsonText(source) => JsonExportValue::Tagged {
            kind: "json_text",
            value: serde_json::Value::String(source.clone()),
        },
        Value::Bytes(bytes) | Value::TextBytes(bytes) => JsonExportValue::Tagged {
            kind: "bytes",
            value: serde_json::Value::String(super::hex_encode(bytes)),
        },
        value => JsonExportValue::Value(value_to_json(value)),
    }
}

pub(crate) fn row_to_json_object(names: &[String], row: &[Value]) -> serde_json::Value {
    let mut object = serde_json::Map::with_capacity(names.len());
    for (index, name) in names.iter().enumerate() {
        let value = match row.get(index) {
            Some(value) => value_to_json(value),
            None => serde_json::Value::Null,
        };
        object.insert(name.clone(), value);
    }
    serde_json::Value::Object(object)
}

fn value_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(value) => serde_json::Value::Bool(*value),
        Value::Int(value) => serde_json::Value::Number((*value).into()),
        Value::Float(value) => serde_json::Number::from_f64(*value).map_or_else(
            || serde_json::Value::String(value.to_string()),
            serde_json::Value::Number,
        ),
        Value::Decimal(value) => match value.to_string().parse() {
            Ok(value) => serde_json::Value::Number(value),
            Err(_) => serde_json::Value::String(value.to_string()),
        },
        Value::Json(value) => value.as_ref().clone(),
        _ => value_to_text(value).map_or(serde_json::Value::Null, serde_json::Value::String),
    }
}

pub(crate) struct JsonWriter {
    names: Vec<String>,
    mixed_columns: Vec<bool>,
}

impl JsonWriter {
    pub(crate) fn new() -> Self {
        Self {
            names: Vec::new(),
            mixed_columns: Vec::new(),
        }
    }
}

impl ResultWriter for JsonWriter {
    fn begin(&mut self, output: &mut dyn Write, columns: &[ColumnInfo]) -> Result<(), ExportError> {
        self.names = json_field_names(columns);
        self.mixed_columns = columns
            .iter()
            .map(|column| column.data_type.eq_ignore_ascii_case("mixed"))
            .collect();
        output.write_all(b"[\n")?;
        Ok(())
    }

    fn write_row(&mut self, output: &mut dyn Write, index: usize, row: &[Value]) -> Result<(), ExportError> {
        if index != 0 {
            output.write_all(b",\n")?;
        }
        let object = raw_json_object(&self.names, &self.mixed_columns, row);
        serde_json::to_writer(&mut *output, &object).map_err(io::Error::from)?;
        Ok(())
    }

    fn finish(&mut self, output: &mut (dyn Write + Send)) -> Result<(), ExportError> {
        output.write_all(b"\n]\n")?;
        Ok(())
    }
}

pub(crate) struct JsonLinesWriter {
    names: Vec<String>,
    mixed_columns: Vec<bool>,
}

impl JsonLinesWriter {
    pub(crate) fn new() -> Self {
        Self {
            names: Vec::new(),
            mixed_columns: Vec::new(),
        }
    }
}

impl ResultWriter for JsonLinesWriter {
    fn begin(&mut self, _output: &mut dyn Write, columns: &[ColumnInfo]) -> Result<(), ExportError> {
        self.names = json_field_names(columns);
        self.mixed_columns = columns
            .iter()
            .map(|column| column.data_type.eq_ignore_ascii_case("mixed"))
            .collect();
        Ok(())
    }

    fn write_row(&mut self, output: &mut dyn Write, _index: usize, row: &[Value]) -> Result<(), ExportError> {
        let object = raw_json_object(&self.names, &self.mixed_columns, row);
        serde_json::to_writer(&mut *output, &object).map_err(io::Error::from)?;
        output.write_all(b"\n")?;
        Ok(())
    }

    fn finish(&mut self, _output: &mut (dyn Write + Send)) -> Result<(), ExportError> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "json_tests.rs"]
mod tests;
