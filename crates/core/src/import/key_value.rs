use std::collections::HashSet;

use super::{MAX_DOCUMENT_BATCH_BYTES, MAX_DOCUMENT_BATCH_ROWS};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct KeyValueItem<'a> {
    pub key: &'a [u8],
    pub value: &'a [u8],
}

impl std::fmt::Debug for KeyValueItem<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("KeyValueItem([redacted])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyValueBatchError {
    #[error("invalid Redis database")]
    InvalidDatabase,
    #[error("invalid key-value batch size")]
    InvalidRowCount,
    #[error("duplicate key in import batch")]
    DuplicateKey,
    #[error("key-value batch is too large")]
    TooLarge,
}

pub fn validate_key_value_batch(database: &str, items: &[KeyValueItem<'_>]) -> Result<u8, KeyValueBatchError> {
    let index = database
        .strip_prefix("db")
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|index| database == format!("db{index}"))
        .ok_or(KeyValueBatchError::InvalidDatabase)?;
    if items.is_empty() || items.len() > MAX_DOCUMENT_BATCH_ROWS {
        return Err(KeyValueBatchError::InvalidRowCount);
    }
    let mut keys = HashSet::with_capacity(items.len());
    let mut bytes = 0usize;
    for item in items {
        if !keys.insert(item.key) {
            return Err(KeyValueBatchError::DuplicateKey);
        }
        bytes = bytes
            .saturating_add(item.key.len())
            .saturating_add(item.value.len())
            .saturating_add(16);
        if bytes > MAX_DOCUMENT_BATCH_BYTES {
            return Err(KeyValueBatchError::TooLarge);
        }
    }
    Ok(index)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyValuePlanError {
    #[error("Redis import input is truncated")]
    Truncated,
    #[error("Redis imports require exactly the Key and Value CSV columns")]
    InvalidColumns,
    #[error("Redis imports require CSV field presence")]
    UnsupportedFormat,
    #[error("Redis imports require both Key and Value on every row")]
    MissingField,
    #[error("Redis imports cannot use a null marker")]
    NullField,
    #[error("a Key or Value holds an export marker for a value that could not be read, not real data")]
    UndecodableMarker,
    #[error("{0}")]
    InvalidBatch(#[from] KeyValueBatchError),
}

pub fn plan_key_values<'a>(
    database: &str,
    sheet: &'a super::CsvSheet,
    null_marker: Option<&str>,
) -> Result<Vec<KeyValueItem<'a>>, KeyValuePlanError> {
    if sheet.truncated {
        return Err(KeyValuePlanError::Truncated);
    }
    if sheet.headers.len() != 2 {
        return Err(KeyValuePlanError::InvalidColumns);
    }
    let key = sheet
        .headers
        .iter()
        .position(|name| name == "Key")
        .ok_or(KeyValuePlanError::InvalidColumns)?;
    let value = sheet
        .headers
        .iter()
        .position(|name| name == "Value")
        .ok_or(KeyValuePlanError::InvalidColumns)?;
    let mut items = Vec::with_capacity(sheet.rows.len().min(MAX_DOCUMENT_BATCH_ROWS));
    for row in sheet.rows.iter() {
        if row.is_workbook() {
            return Err(KeyValuePlanError::UnsupportedFormat);
        }
        if row.csv_field(2) != super::CsvField::Missing {
            return Err(KeyValuePlanError::InvalidColumns);
        }
        let (super::CsvField::Present(key), super::CsvField::Present(value)) =
            (row.csv_field(key), row.csv_field(value))
        else {
            return Err(KeyValuePlanError::MissingField);
        };
        if null_marker.is_some_and(|marker| key == marker || value == marker) {
            return Err(KeyValuePlanError::NullField);
        }
        if super::is_undecodable_marker(key) || super::is_undecodable_marker(value) {
            return Err(KeyValuePlanError::UndecodableMarker);
        }
        items.push(KeyValueItem {
            key: key.as_bytes(),
            value: value.as_bytes(),
        });
        if items.len() > MAX_DOCUMENT_BATCH_ROWS {
            return Err(KeyValueBatchError::InvalidRowCount.into());
        }
    }
    validate_key_value_batch(database, &items)?;
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_marker_for_an_unreadable_value_is_refused_as_redis_data() {
        let options = super::super::CsvImportOptions::default();
        let sheet = super::super::read_csv(b"Key,Value\none,<undecodable hash>\n", &options, None).unwrap();
        assert!(matches!(
            plan_key_values("db1", &sheet, None),
            Err(KeyValuePlanError::UndecodableMarker)
        ));
    }

    #[test]
    fn csv_mapping_refuses_missing_and_duplicate_keys() {
        let options = super::super::CsvImportOptions::default();
        let sheet = super::super::read_csv(b"Value,Key\nhello,one\n,empty\n", &options, None).unwrap();
        let items = plan_key_values("db1", &sheet, None).unwrap();
        assert_eq!((items[0].key, items[0].value), (b"one".as_slice(), b"hello".as_slice()));
        assert_eq!(items[1].value, b"");
        let missing = super::super::read_csv(b"Key,Value\none\n", &options, None).unwrap();
        assert!(matches!(
            plan_key_values("db1", &missing, None),
            Err(KeyValuePlanError::MissingField)
        ));
        let duplicate = super::super::read_csv(b"Key,Value\none,a\none,b\n", &options, None).unwrap();
        assert!(matches!(
            plan_key_values("db1", &duplicate, None),
            Err(KeyValuePlanError::InvalidBatch(KeyValueBatchError::DuplicateKey))
        ));
        let truncated = super::super::read_csv(b"Key,Value\na,b\nc,d\n", &options, Some(1)).unwrap();
        assert!(matches!(
            plan_key_values("db1", &truncated, None),
            Err(KeyValuePlanError::Truncated)
        ));
    }

    #[test]
    fn validates_database_duplicates_limits_and_redacts_values() {
        let item = KeyValueItem {
            key: b"secret-key",
            value: b"secret-value",
        };
        assert_eq!(validate_key_value_batch("db0", &[item]), Ok(0));
        assert_eq!(
            validate_key_value_batch("db00", &[item]),
            Err(KeyValueBatchError::InvalidDatabase)
        );
        assert_eq!(
            validate_key_value_batch("db0", &[item, item]),
            Err(KeyValueBatchError::DuplicateKey)
        );
        assert_eq!(
            validate_key_value_batch("db0", &[]),
            Err(KeyValueBatchError::InvalidRowCount)
        );
        let formatted = format!("{item:?}");
        assert!(!formatted.contains("secret"));
    }
}
