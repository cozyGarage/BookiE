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

#[cfg(test)]
mod tests {
    use super::*;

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
