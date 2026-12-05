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
        Value::Date(days) => temporal_text(date(days), "%Y-%m-%d")?,
        Value::TimeMillis(millis) => temporal_text(time(i64::from(millis) * 1_000_000), "%H:%M:%S%.3f")?,
        Value::TimeMicros(micros) => temporal_text(micros.checked_mul(1_000).and_then(time), "%H:%M:%S%.6f")?,
        Value::TimestampMillis(millis) => temporal_text(stamp(millis, 1_000_000), "%Y-%m-%dT%H:%M:%S%.3fZ")?,
        Value::TimestampMicros(micros) => temporal_text(stamp(micros, 1_000), "%Y-%m-%dT%H:%M:%S%.6fZ")?,
        Value::TimestampNanos(nanos) => temporal_text(stamp(nanos, 1), "%Y-%m-%dT%H:%M:%S%.9fZ")?,
        Value::LocalTimestampMillis(millis) => temporal_text(stamp(millis, 1_000_000), "%Y-%m-%dT%H:%M:%S%.3f")?,
        Value::LocalTimestampMicros(micros) => temporal_text(stamp(micros, 1_000), "%Y-%m-%dT%H:%M:%S%.6f")?,
        Value::LocalTimestampNanos(nanos) => temporal_text(stamp(nanos, 1), "%Y-%m-%dT%H:%M:%S%.9f")?,
        other => {
            return Err(AvroError::Invalid(format!(
                "an Avro {} value has no exact JSON form",
                kind(&other)
            )));
        }
    })
}

fn date(days: i32) -> Option<chrono::NaiveDateTime> {
    chrono::NaiveDate::from_ymd_opt(1970, 1, 1)?
        .checked_add_signed(chrono::TimeDelta::try_days(i64::from(days))?)?
        .and_hms_opt(0, 0, 0)
}

fn time(nanos_of_day: i64) -> Option<chrono::NaiveDateTime> {
    let seconds = u32::try_from(nanos_of_day.div_euclid(1_000_000_000)).ok()?;
    let nanos = u32::try_from(nanos_of_day.rem_euclid(1_000_000_000)).ok()?;
    let time = chrono::NaiveTime::from_num_seconds_from_midnight_opt(seconds, nanos)?;
    Some(chrono::NaiveDate::from_ymd_opt(1970, 1, 1)?.and_time(time))
}

fn stamp(units: i64, nanos_per_unit: i64) -> Option<chrono::NaiveDateTime> {
    let nanos = i128::from(units) * i128::from(nanos_per_unit);
    let seconds = i64::try_from(nanos.div_euclid(1_000_000_000)).ok()?;
    let fraction = u32::try_from(nanos.rem_euclid(1_000_000_000)).ok()?;
    chrono::DateTime::from_timestamp(seconds, fraction).map(|stamp| stamp.naive_utc())
}

fn temporal_text(value: Option<chrono::NaiveDateTime>, format: &str) -> Result<serde_json::Value, AvroError> {
    value
        .map(|value| serde_json::Value::String(value.format(format).to_string()))
        .ok_or_else(|| AvroError::Invalid("an Avro date or time is outside the supported range".into()))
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
        Value::Decimal(_) | Value::BigDecimal(_) => "decimal",
        Value::Duration(_) => "duration",
        _ => "logical",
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
        let decimal = single(
            r#"{"type":"bytes","logicalType":"decimal","precision":4,"scale":2}"#,
            Value::Decimal(apache_avro::Decimal::new([0x04, 0xd2]).unwrap()),
        );
        let error = decode_container(&decimal).unwrap_err();
        assert_eq!(
            error,
            AvroError::Invalid("an Avro decimal value has no exact JSON form".into())
        );
        let finite = single(r#"{"type":"double"}"#, Value::Double(1.5));
        assert_eq!(decode_container(&finite).unwrap().0, [serde_json::json!(1.5)]);
    }

    #[test]
    fn dates_and_timestamps_preview_as_exact_iso_text() {
        for (schema, value, expected) in [
            (
                r#"{"type":"int","logicalType":"date"}"#,
                Value::Date(19723),
                "2024-01-01",
            ),
            (r#"{"type":"int","logicalType":"date"}"#, Value::Date(-1), "1969-12-31"),
            (
                r#"{"type":"int","logicalType":"time-millis"}"#,
                Value::TimeMillis(45_296_789),
                "12:34:56.789",
            ),
            (
                r#"{"type":"long","logicalType":"time-micros"}"#,
                Value::TimeMicros(45_296_000_001),
                "12:34:56.000001",
            ),
            (
                r#"{"type":"long","logicalType":"timestamp-millis"}"#,
                Value::TimestampMillis(1_704_067_200_123),
                "2024-01-01T00:00:00.123Z",
            ),
            (
                r#"{"type":"long","logicalType":"timestamp-micros"}"#,
                Value::TimestampMicros(-1),
                "1969-12-31T23:59:59.999999Z",
            ),
            (
                r#"{"type":"long","logicalType":"local-timestamp-millis"}"#,
                Value::LocalTimestampMillis(1_704_067_200_000),
                "2024-01-01T00:00:00.000",
            ),
        ] {
            let container = single(schema, value);
            assert_eq!(
                decode_container(&container).unwrap().0,
                [serde_json::json!(expected)],
                "{schema}"
            );
        }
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
