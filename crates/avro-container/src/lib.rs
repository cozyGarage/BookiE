use apache_avro::Reader;
use apache_avro::types::Value;

pub const MAX_RECORDS: usize = 1000;
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_DECODED_BLOCK_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum AvroError {
    TooLarge,
    Invalid(String),
}

pub fn decode_container(bytes: &[u8]) -> Result<(Vec<serde_json::Value>, bool), AvroError> {
    if bytes.len() > MAX_BYTES {
        return Err(AvroError::TooLarge);
    }
    apache_avro::util::max_allocation_bytes(MAX_DECODED_BLOCK_BYTES);
    let reader = Reader::new(bytes).map_err(|error| AvroError::Invalid(error.to_string()))?;
    let mut records = Vec::new();
    for record in reader {
        let value = record.map_err(|error| AvroError::Invalid(error.to_string()))?;
        if records.len() == MAX_RECORDS {
            return Ok((records, true));
        }
        records.push(to_json(value)?);
    }
    Ok((records, false))
}

fn to_json(value: Value) -> Result<serde_json::Value, AvroError> {
    Ok(match value {
        Value::Null => serde_json::Value::Null,
        Value::Boolean(b) => serde_json::Value::Bool(b),
        Value::Int(n) => serde_json::Value::from(n),
        Value::Long(n) => serde_json::Value::from(n),
        Value::Float(f) => finite(f64::from(f))?,
        Value::Double(f) => finite(f)?,
        Value::String(s) => serde_json::Value::String(s),
        Value::Uuid(id) => serde_json::Value::String(id.to_string()),
        Value::Enum(_, symbol) => serde_json::Value::String(symbol),
        Value::Union(_, inner) => to_json(*inner)?,
        Value::Array(items) => serde_json::Value::Array(items.into_iter().map(to_json).collect::<Result<_, _>>()?),
        Value::Map(entries) => serde_json::Value::Object(
            entries
                .into_iter()
                .map(|(k, v)| Ok((k, to_json(v)?)))
                .collect::<Result<_, AvroError>>()?,
        ),
        Value::Record(fields) => serde_json::Value::Object(
            fields
                .into_iter()
                .map(|(k, v)| Ok((k, to_json(v)?)))
                .collect::<Result<_, AvroError>>()?,
        ),
        other => {
            return Err(AvroError::Invalid(format!(
                "an Avro {} value has no exact JSON form",
                kind(&other)
            )));
        }
    })
}

fn finite(number: f64) -> Result<serde_json::Value, AvroError> {
    if number.is_finite() {
        return Ok(serde_json::Value::from(number));
    }
    Err(AvroError::Invalid(
        "a NaN or infinite Avro float has no exact JSON form".into(),
    ))
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Bytes(_) => "bytes",
        Value::Fixed(..) => "fixed",
        Value::Date(_) => "date",
        Value::Decimal(_) | Value::BigDecimal(_) => "decimal",
        Value::Duration(_) => "duration",
        _ => "time or timestamp",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apache_avro::{Schema, Writer};

    fn container(records: usize) -> Vec<u8> {
        let schema = Schema::parse_str(
            r#"{"type":"record","name":"Order","fields":[{"name":"id","type":"long"},{"name":"note","type":["null","string"]}]}"#,
        )
        .unwrap();
        let mut writer = Writer::new(&schema, Vec::new()).unwrap();
        for n in 0..records {
            let mut record = apache_avro::types::Record::new(&schema).unwrap();
            record.put("id", n as i64);
            record.put(
                "note",
                if n % 2 == 0 {
                    Value::Union(1, Box::new(Value::String(format!("n{n}"))))
                } else {
                    Value::Union(0, Box::new(Value::Null))
                },
            );
            writer.append_value(record).unwrap();
        }
        writer.into_inner().unwrap()
    }

    fn single(schema: &str, value: Value) -> Vec<u8> {
        let schema = Schema::parse_str(schema).unwrap();
        let mut writer = Writer::new(&schema, Vec::new()).unwrap();
        writer.append_value(value).unwrap();
        writer.into_inner().unwrap()
    }

    #[test]
    fn values_without_an_exact_json_form_are_refused_not_nulled_or_debug_printed() {
        let nan = single(r#"{"type":"double"}"#, Value::Double(f64::NAN));
        assert!(matches!(decode_container(&nan), Err(AvroError::Invalid(_))));
        let date = single(r#"{"type":"int","logicalType":"date"}"#, Value::Date(19723));
        let error = decode_container(&date).unwrap_err();
        assert_eq!(
            error,
            AvroError::Invalid("an Avro date value has no exact JSON form".into())
        );
        let finite = single(r#"{"type":"double"}"#, Value::Double(1.5));
        assert_eq!(decode_container(&finite).unwrap().0, [serde_json::json!(1.5)]);
    }

    #[test]
    fn a_container_decodes_with_its_own_schema_and_unions_unwrap() {
        let (records, more) = decode_container(&container(3)).unwrap();
        assert!(!more);
        assert_eq!(records[0], serde_json::json!({"id": 0, "note": "n0"}));
        assert_eq!(records[1], serde_json::json!({"id": 1, "note": null}));
    }

    #[test]
    fn a_container_over_the_record_limit_says_so() {
        let (records, more) = decode_container(&container(MAX_RECORDS + 1)).unwrap();
        assert_eq!(records.len(), MAX_RECORDS);
        assert!(more);
    }

    #[test]
    fn a_small_compressed_block_that_inflates_far_past_the_limit_is_refused() {
        use apache_avro::{Codec, DeflateSettings};
        let schema =
            Schema::parse_str(r#"{"type":"record","name":"Blob","fields":[{"name":"text","type":"string"}]}"#).unwrap();
        let mut writer = Writer::with_codec(&schema, Vec::new(), Codec::Deflate(DeflateSettings::default())).unwrap();
        let mut record = apache_avro::types::Record::new(&schema).unwrap();
        record.put("text", "a".repeat(MAX_DECODED_BLOCK_BYTES + 16 * 1024 * 1024));
        writer.append_value(record).unwrap();
        let bomb = writer.into_inner().unwrap();

        assert!(
            bomb.len() < MAX_BYTES / 100,
            "the test file must stay small: {}",
            bomb.len()
        );
        assert!(matches!(decode_container(&bomb), Err(AvroError::Invalid(_))));
    }

    #[test]
    fn bytes_that_are_not_a_container_are_refused_not_guessed() {
        assert!(matches!(decode_container(b"not avro"), Err(AvroError::Invalid(_))));
        let too_big = vec![0u8; MAX_BYTES + 1];
        assert_eq!(decode_container(&too_big), Err(AvroError::TooLarge));
    }
}
