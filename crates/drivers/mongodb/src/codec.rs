use std::collections::BTreeMap;

use mongodb::bson::{Bson, Document};

use bookie_core::{ColumnInfo, DriverError, Value};

const EXTJSON_MARKERS: &[&str] = &[
    "$binary",
    "$code",
    "$date",
    "$dbPointer",
    "$decimal128",
    "$maxKey",
    "$minKey",
    "$numberDecimal",
    "$numberDouble",
    "$numberInt",
    "$numberLong",
    "$oid",
    "$regularExpression",
    "$scope",
    "$symbol",
    "$timestamp",
    "$undefined",
];

pub(super) fn value_to_bson(value: &Value) -> Result<Bson, DriverError> {
    use mongodb::bson::{Binary, DateTime, spec::BinarySubtype};

    let unsupported = || DriverError::Unsupported("MongoDB cannot losslessly bind this grid value".into());
    Ok(match value {
        Value::Null => Bson::Null,
        Value::Bool(value) => Bson::Boolean(*value),
        Value::Int(value) => Bson::Int64(*value),
        Value::Float(value) => Bson::Double(*value),
        Value::Text(value) => Bson::String(value.clone()),
        Value::Bytes(value) => Bson::Binary(Binary {
            subtype: BinarySubtype::Generic,
            bytes: value.clone(),
        }),
        Value::Date(value) => {
            let Some(stamp) = value.and_hms_opt(0, 0, 0) else {
                return Err(unsupported());
            };
            Bson::DateTime(DateTime::from_millis(stamp.and_utc().timestamp_millis()))
        }
        Value::Time(value) => Bson::String(value.to_string()),
        Value::DateTime(value) if value.and_utc().timestamp_subsec_nanos() % 1_000_000 == 0 => {
            Bson::DateTime(DateTime::from_millis(value.and_utc().timestamp_millis()))
        }
        Value::TimestampTz(value) if value.timestamp_subsec_nanos() % 1_000_000 == 0 => {
            Bson::DateTime(DateTime::from_millis(value.timestamp_millis()))
        }
        Value::Decimal(value) => Bson::Decimal128(value.to_string().parse().map_err(|_| unsupported())?),
        Value::Uuid(value) => Bson::Binary(Binary {
            subtype: BinarySubtype::Uuid,
            bytes: value.as_bytes().to_vec(),
        }),
        Value::Json(value) => Bson::try_from(value.as_ref().clone()).map_err(|_| unsupported())?,
        Value::DateTime(_)
        | Value::TimestampTz(_)
        | Value::JsonText(_)
        | Value::Undecodable(_)
        | Value::TextBytes(_) => {
            return Err(unsupported());
        }
    })
}

pub(super) fn columns_from_docs(docs: &[Document]) -> Vec<ColumnInfo> {
    let mut union: BTreeMap<String, String> = BTreeMap::new();
    for doc in docs {
        for (key, value) in doc {
            observe_bson_type(&mut union, key, value);
        }
    }
    columns_from_types(union)
}

pub(super) fn columns_from_types(mut union: BTreeMap<String, String>) -> Vec<ColumnInfo> {
    let mut columns = Vec::new();
    if let Some(ty) = union.remove("_id") {
        columns.push(ColumnInfo {
            name: "_id".into(),
            data_type: ty,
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
        });
    }
    for (name, data_type) in union {
        columns.push(ColumnInfo {
            name,
            data_type,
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
        });
    }
    columns
}

pub(super) fn merge_page_types(columns: &mut Vec<ColumnInfo>, docs: &[Document]) {
    for page_column in columns_from_docs(docs) {
        if let Some(column) = columns.iter_mut().find(|column| column.name == page_column.name) {
            if column.data_type != page_column.data_type {
                column.data_type = "mixed".into();
            }
        } else {
            columns.push(page_column);
        }
    }
}

pub(super) fn observe_bson_type(union: &mut BTreeMap<String, String>, key: &str, value: &Bson) {
    let bson_type = bson_type_name(value);
    union
        .entry(key.to_owned())
        .and_modify(|data_type| {
            if data_type != &bson_type {
                *data_type = "mixed".into();
            }
        })
        .or_insert(bson_type);
}

#[cfg(test)]
pub(super) fn document_to_row(doc: &Document, columns: &[ColumnInfo]) -> Vec<Value> {
    let mut row = Vec::with_capacity(columns.len());
    document_to_row_into(doc, columns, &mut row);
    row
}

pub(super) fn document_to_row_into(doc: &Document, columns: &[ColumnInfo], row: &mut Vec<Value>) {
    row.extend(columns.iter().map(|c| match doc.get(&c.name) {
        Some(b) if c.data_type == "mixed" => Value::Json(Box::new(b.clone().into_canonical_extjson())),
        Some(b) => bson_to_value(b),
        None => Value::Undecodable(Value::MISSING_FIELD.into()),
    }));
}

pub(super) fn bson_to_value(b: &Bson) -> Value {
    match b {
        Bson::Null => Value::Null,
        Bson::Boolean(v) => Value::Bool(*v),
        Bson::Int32(v) => Value::Int(*v as i64),
        Bson::Int64(v) => Value::Int(*v),
        Bson::Double(v) => Value::Float(*v),
        Bson::String(v) => Value::Text(v.clone()),
        Bson::ObjectId(v) => Value::Json(Box::new(serde_json::json!({"$oid": v.to_hex()}))),
        Bson::DateTime(v) => v.try_to_rfc3339_string().map_or_else(
            |_| Value::Json(Box::new(Bson::DateTime(*v).into_canonical_extjson())),
            Value::Text,
        ),
        Bson::Binary(bin) if bin.subtype == mongodb::bson::spec::BinarySubtype::Generic => {
            Value::Bytes(bin.bytes.clone())
        }
        Bson::Binary(bin) => Value::Json(Box::new(Bson::Binary(bin.clone()).into_canonical_extjson())),
        Bson::Decimal128(d) => Value::Text(d.to_string()),
        // Plain JSON strings cannot retain BSON-only kinds such as Decimal128,
        // binary subtype, ObjectId or the full BSON date representation.
        Bson::Document(d) => Value::Json(Box::new(Bson::Document(d.clone()).into_canonical_extjson())),
        Bson::Array(a) => Value::Json(Box::new(Bson::Array(a.clone()).into_canonical_extjson())),
        // Preserve BSON-only top-level kinds as Extended JSON instead of a
        // display string that looks editable but cannot be written back as
        // the original BSON type.
        other => Value::Json(Box::new(other.clone().into_canonical_extjson())),
    }
}

pub(super) fn bson_type_name(b: &Bson) -> String {
    match b {
        Bson::Null => "null",
        Bson::Boolean(_) => "bool",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::ObjectId(_) => "ObjectId",
        Bson::DateTime(_) => "date",
        Bson::Binary(binary) => return format!("binData-subtype-{:02x}", u8::from(binary.subtype)),
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Decimal128(_) => "decimal",
        Bson::RegularExpression(_) => "regex",
        Bson::JavaScriptCode(_) => "javascript",
        Bson::JavaScriptCodeWithScope(_) => "javascriptwithscope",
        Bson::Timestamp(_) => "bsonTimestamp",
        Bson::Symbol(_) => "symbol",
        Bson::Undefined => "undefined",
        Bson::DbPointer(_) => "dbpointer",
        Bson::MinKey => "minkey",
        Bson::MaxKey => "maxkey",
    }
    .into()
}

pub(super) fn serde_json_to_document(src: &str) -> Result<Document, String> {
    let value: serde_json::Value = serde_json::from_str(src).map_err(|e| format!("JSON parse error: {e}"))?;
    match json_to_bson(value)? {
        Bson::Document(document) => Ok(document),
        _ => Err("expected a JSON object".into()),
    }
}

// Serializing serde_json::Value through BSON exposes serde_json's private
// arbitrary-precision number representation as a document. Convert values
// explicitly so numeric predicates and inserted numbers stay BSON numbers.
fn json_to_bson(value: serde_json::Value) -> Result<Bson, String> {
    Ok(match value {
        serde_json::Value::Null => Bson::Null,
        serde_json::Value::Bool(value) => Bson::Boolean(value),
        serde_json::Value::String(value) => Bson::String(value),
        serde_json::Value::Number(value) => {
            if let Some(integer) = value.as_i64() {
                Bson::Int64(integer)
            } else if value.as_u64().is_some() || is_integer_literal(&value.to_string()) {
                Bson::Decimal128(
                    value
                        .to_string()
                        .parse()
                        .map_err(|error| format!("BSON number: {error}"))?,
                )
            } else {
                Bson::Double(
                    value
                        .as_f64()
                        .filter(|value| value.is_finite())
                        .ok_or("BSON number out of range")?,
                )
            }
        }
        serde_json::Value::Array(values) => {
            Bson::Array(values.into_iter().map(json_to_bson).collect::<Result<_, _>>()?)
        }
        serde_json::Value::Object(values) => bson_from_json_object(values)?,
    })
}

pub(super) fn relaxed_extended_json_for_display(value: &serde_json::Value) -> Option<serde_json::Value> {
    if !contains_extended_json_marker(value) {
        return None;
    }
    json_to_bson(value.clone()).ok().map(|bson| bson.into_relaxed_extjson())
}

fn contains_extended_json_marker(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Array(values) => values.iter().any(contains_extended_json_marker),
        serde_json::Value::Object(values) => values
            .iter()
            .any(|(key, value)| EXTJSON_MARKERS.contains(&key.as_str()) || contains_extended_json_marker(value)),
        _ => false,
    }
}

// Canonical and relaxed Extended JSON objects encode BSON scalar types.
// Recognize these before recursively treating the object as a plain document
// so exported Mongo results can be re-imported.
fn bson_from_json_object(values: serde_json::Map<String, serde_json::Value>) -> Result<Bson, String> {
    if values.keys().any(|key| EXTJSON_MARKERS.contains(&key.as_str())) {
        return Bson::try_from(serde_json::Value::Object(values)).map_err(|error| error.to_string());
    }
    Ok(Bson::Document(
        values
            .into_iter()
            .map(|(key, value)| Ok((key, json_to_bson(value)?)))
            .collect::<Result<_, String>>()?,
    ))
}

#[cfg(test)]
#[path = "codec_tests.rs"]
mod tests;

fn is_integer_literal(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}
