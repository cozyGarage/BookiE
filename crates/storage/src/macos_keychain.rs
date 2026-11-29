use std::collections::{BTreeMap, HashMap};

use secrecy::{ExposeSecret, SecretString};
use security_framework::passwords::{PasswordOptions, delete_generic_password, generic_password, set_generic_password};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    AuditSqlHashKey, KIND_AUDIT_SQL_HASH_KEY, attrs_for, audit_sql_hash_key_value, new_audit_sql_hash_key,
    parse_audit_sql_hash_key, read_audit_sql_hash_key_file, write_audit_sql_hash_key_file,
};
use crate::{KeyringFailure, error::StorageError};

fn identity(attrs: &HashMap<&'static str, String>) -> Result<(String, String), StorageError> {
    let schema = attrs
        .get("xdg:schema")
        .ok_or_else(|| StorageError::Schema("missing credential schema".into()))?;
    let sorted: BTreeMap<_, _> = attrs.iter().filter(|(name, _)| **name != "xdg:schema").collect();
    Ok((schema.clone(), serde_json::to_string(&sorted)?))
}

fn keychain_error(error: security_framework::base::Error) -> StorageError {
    let failure = match error.code() {
        -25291 => KeyringFailure::Unavailable,
        -25308 => KeyringFailure::Locked,
        -128 => KeyringFailure::UnlockCancelled,
        _ => KeyringFailure::Other(format!("macOS Keychain error {}", error.code())),
    };
    StorageError::Keyring(failure)
}

fn join_error(error: tokio::task::JoinError) -> StorageError {
    StorageError::Keyring(KeyringFailure::Other(format!("Keychain task failed: {error}")))
}

pub(super) async fn store(
    attrs: &HashMap<&'static str, String>,
    value: &str,
    _label: &str,
) -> Result<(), StorageError> {
    let (service, account) = identity(attrs)?;
    let value = SecretString::new(value.to_owned().into());
    tokio::task::spawn_blocking(move || {
        set_generic_password(&service, &account, value.expose_secret().as_bytes()).map_err(keychain_error)
    })
    .await
    .map_err(join_error)?
}

pub(super) async fn load(attrs: &HashMap<&'static str, String>) -> Result<Option<SecretString>, StorageError> {
    let (service, account) = identity(attrs)?;
    tokio::task::spawn_blocking(move || {
        match generic_password(PasswordOptions::new_generic_password(&service, &account)) {
            Ok(value) => {
                let value = Zeroizing::new(value);
                let text =
                    std::str::from_utf8(&value).map_err(|_| StorageError::Schema("secret is not UTF-8".into()))?;
                Ok(Some(SecretString::new(text.to_owned().into())))
            }
            Err(error) if error.code() == -25300 => Ok(None),
            Err(error) => Err(keychain_error(error)),
        }
    })
    .await
    .map_err(join_error)?
}

pub(super) async fn delete(attrs: &HashMap<&'static str, String>) -> Result<(), StorageError> {
    let (service, account) = identity(attrs)?;
    tokio::task::spawn_blocking(move || match delete_generic_password(&service, &account) {
        Ok(()) => Ok(()),
        Err(error) if error.code() == -25300 => Ok(()),
        Err(error) => Err(keychain_error(error)),
    })
    .await
    .map_err(join_error)?
}

pub(super) async fn load_or_create_audit_sql_hash_key() -> Result<AuditSqlHashKey, StorageError> {
    let path = crate::data_path("audit-sql-hash-key")?;
    let _lock = crate::file_access::lock_path(&path).await?;
    let attrs = attrs_for(Uuid::nil(), KIND_AUDIT_SQL_HASH_KEY);
    let available = match load(&attrs).await {
        Ok(Some(value)) => return parse_audit_sql_hash_key(value.expose_secret()),
        Ok(None) => true,
        Err(StorageError::Keyring(KeyringFailure::Unavailable)) => false,
        Err(error) => return Err(error),
    };
    let existing = read_audit_sql_hash_key_file(&path).await?;
    let from_file = existing.is_some();
    let key = existing.unwrap_or_else(new_audit_sql_hash_key);
    if available {
        match store(&attrs, &audit_sql_hash_key_value(&key), "BookiE audit SQL hash key").await {
            Ok(()) => return Ok(key),
            Err(StorageError::Keyring(KeyringFailure::Unavailable)) => {}
            Err(error) => return Err(error),
        }
    }
    if !from_file {
        write_audit_sql_hash_key_file(&path, &key).await?;
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_preserve_kind_hop_revision_and_schema() {
        let connection = Uuid::new_v4();
        let first =
            super::super::attrs_for_hop(connection, Uuid::new_v4(), 1, super::super::SshHopSecretKind::Password);
        let mut second = first.clone();
        second.insert("credential-revision", "2".into());
        assert_ne!(identity(&first).unwrap(), identity(&second).unwrap());
        second = first.clone();
        second.insert("xdg:schema", "other".into());
        assert_ne!(identity(&first).unwrap(), identity(&second).unwrap());
        assert_eq!(identity(&first).unwrap(), identity(&first.clone()).unwrap());
    }

    #[test]
    fn errors_do_not_turn_locked_or_cancelled_keychains_into_missing_items() {
        for (code, expected) in [
            (-25291, KeyringFailure::Unavailable),
            (-25308, KeyringFailure::Locked),
            (-128, KeyringFailure::UnlockCancelled),
        ] {
            assert!(
                matches!(keychain_error(security_framework::base::Error::from_code(code)), StorageError::Keyring(actual) if actual == expected)
            );
        }
    }
}
