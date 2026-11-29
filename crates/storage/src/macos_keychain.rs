use std::collections::HashMap;

use secrecy::{ExposeSecret, SecretString};
use security_framework::passwords::{PasswordOptions, delete_generic_password, generic_password, set_generic_password};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    AuditSqlHashKey, KIND_AUDIT_SQL_HASH_KEY, attrs_for, audit_sql_hash_key_value, keychain_identity,
    new_audit_sql_hash_key, parse_audit_sql_hash_key, read_audit_sql_hash_key_file, write_audit_sql_hash_key_file,
};
use crate::{KeyringFailure, error::StorageError};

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
    let (service, account) = keychain_identity(attrs)?;
    let value = SecretString::new(value.to_owned().into());
    tokio::task::spawn_blocking(move || {
        set_generic_password(&service, &account, value.expose_secret().as_bytes()).map_err(keychain_error)
    })
    .await
    .map_err(join_error)?
}

pub(super) async fn load(attrs: &HashMap<&'static str, String>) -> Result<Option<SecretString>, StorageError> {
    let (service, account) = keychain_identity(attrs)?;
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
    let (service, account) = keychain_identity(attrs)?;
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

    #[tokio::test]
    async fn keychain_round_trip_keeps_distinct_hop_revisions() {
        if std::env::var_os("BOOKIE_TEST_MACOS_KEYCHAIN").is_none() {
            return;
        }
        let connection = Uuid::new_v4();
        let hop = Uuid::new_v4();
        let first = super::super::attrs_for_hop(connection, hop, 1, super::super::SshHopSecretKind::Password);
        let second = super::super::attrs_for_hop(connection, hop, 2, super::super::SshHopSecretKind::Password);
        let result = async {
            store(&first, "first", "test").await?;
            store(&second, "second", "test").await?;
            store(&first, "replacement", "test").await?;
            let first_value = load(&first).await?;
            let second_value = load(&second).await?;
            delete(&first).await?;
            let removed = load(&first).await?;
            let retained = load(&second).await?;
            Ok::<_, StorageError>((first_value, second_value, removed, retained))
        }
        .await;
        let first_cleanup = delete(&first).await;
        let second_cleanup = delete(&second).await;
        let (first_value, second_value, removed, retained) = result.unwrap();
        first_cleanup.unwrap();
        second_cleanup.unwrap();
        assert_eq!(first_value.as_ref().map(|v| v.expose_secret()), Some("replacement"));
        assert_eq!(second_value.as_ref().map(|v| v.expose_secret()), Some("second"));
        assert!(removed.is_none());
        assert_eq!(retained.as_ref().map(|v| v.expose_secret()), Some("second"));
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
