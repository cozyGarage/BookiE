use std::collections::HashMap;

use oo7::Keyring;
use secrecy::{ExposeSecret, SecretString};
use uuid::Uuid;

use super::{
    AuditSqlHashKey, KIND_AUDIT_SQL_HASH_KEY, attrs_for, audit_sql_hash_key_value, new_audit_sql_hash_key,
    parse_audit_sql_hash_key, read_audit_sql_hash_key_file, write_audit_sql_hash_key_file,
};
use crate::error::StorageError;

pub(super) async fn load_or_create_audit_sql_hash_key() -> Result<AuditSqlHashKey, StorageError> {
    let path = crate::data_path("audit-sql-hash-key")?;
    let _lock = crate::file_access::lock_path(&path).await?;
    let attrs = attrs_for(Uuid::nil(), KIND_AUDIT_SQL_HASH_KEY);
    let (keyring, key) = match open_without_creating_a_keyring().await {
        Ok(Some(keyring)) => match keyring.search_items(&attrs).await {
            Ok(items) => {
                let key = match items.into_iter().next() {
                    Some(item) => {
                        let value = read_secret(&item).await?;
                        Some(parse_audit_sql_hash_key(value.expose_secret())?)
                    }
                    None => None,
                };
                (Some(keyring), key)
            }
            Err(error) if matches!(keyring_failure(&error), crate::KeyringFailure::Unavailable) => (None, None),
            Err(error) => return Err(map_err(error)),
        },
        Ok(None) => (None, None),
        Err(StorageError::Keyring(crate::KeyringFailure::Unavailable)) => (None, None),
        Err(error) => return Err(error),
    };
    if let Some(key) = key {
        return Ok(key);
    }
    if let Some(key) = read_audit_sql_hash_key_file(&path).await? {
        if let Some(keyring) = keyring
            && let Err(error) = store_audit_sql_hash_key(&keyring, &attrs, &key).await
            && !matches!(error, StorageError::Keyring(crate::KeyringFailure::Unavailable))
        {
            return Err(error);
        }
        return Ok(key);
    }
    let key = new_audit_sql_hash_key();
    if let Some(keyring) = keyring {
        match store_audit_sql_hash_key(&keyring, &attrs, &key).await {
            Ok(()) => return Ok(key),
            Err(StorageError::Keyring(crate::KeyringFailure::Unavailable)) => {}
            Err(error) => return Err(error),
        }
    }
    write_audit_sql_hash_key_file(&path, &key).await?;
    Ok(key)
}

async fn store_audit_sql_hash_key(
    keyring: &Keyring,
    attrs: &HashMap<&'static str, String>,
    key: &AuditSqlHashKey,
) -> Result<(), StorageError> {
    keyring
        .create_item(
            "BookiE audit SQL hash key",
            attrs,
            audit_sql_hash_key_value(key).as_bytes(),
            true,
        )
        .await
        .map_err(map_err)
}

pub(super) async fn store(attrs: &HashMap<&'static str, String>, value: &str, label: &str) -> Result<(), StorageError> {
    let keyring = open().await?;
    keyring
        .create_item(label, attrs, value.as_bytes(), true)
        .await
        .map_err(map_err)?;
    Ok(())
}

pub(super) async fn load(attrs: &HashMap<&'static str, String>) -> Result<Option<SecretString>, StorageError> {
    let Some(keyring) = open_without_creating_a_keyring().await? else {
        return Ok(None);
    };
    let items = keyring.search_items(attrs).await.map_err(map_err)?;
    if let Some(item) = items.into_iter().next() {
        return read_secret(&item).await.map(Some);
    }
    let legacy = legacy_attrs(attrs);
    let Some(item) = keyring.search_items(&legacy).await.map_err(map_err)?.into_iter().next() else {
        return Ok(None);
    };
    let value = read_secret(&item).await?;
    let label = item.label().await.map_err(map_err)?;
    if let Err(error) = keyring
        .create_item(
            &label,
            attrs,
            secrecy::ExposeSecret::expose_secret(&value).as_bytes(),
            true,
        )
        .await
    {
        tracing::warn!(%error, "credential could not be copied to the current keyring schema");
    }
    Ok(Some(value))
}

async fn read_secret(item: &oo7::Item) -> Result<SecretString, StorageError> {
    let secret = item.secret().await.map_err(map_err)?;
    let s = String::from_utf8(secret.to_vec()).map_err(|e| StorageError::Schema(format!("secret utf8: {e}")))?;
    Ok(SecretString::new(s.into()))
}

pub(super) fn legacy_attrs(attrs: &HashMap<&'static str, String>) -> HashMap<&'static str, String> {
    let mut legacy = attrs.clone();
    legacy.insert(
        "xdg:schema",
        crate::legacy_state::legacy_secret_schema(crate::secret_schema()),
    );
    legacy
}

pub(super) async fn delete(attrs: &HashMap<&'static str, String>) -> Result<(), StorageError> {
    let Some(keyring) = open_without_creating_a_keyring().await? else {
        return Ok(());
    };
    keyring.delete(attrs).await.map_err(map_err)?;
    keyring.delete(&legacy_attrs(attrs)).await.map_err(map_err)?;
    Ok(())
}

pub(super) async fn open() -> Result<Keyring, StorageError> {
    Keyring::new().await.map_err(open_error)
}

async fn open_without_creating_a_keyring() -> Result<Option<Keyring>, StorageError> {
    if std::path::Path::new("/.flatpak-info").exists() {
        return open().await.map(Some);
    }
    let service = oo7::dbus::Service::new()
        .await
        .map_err(|error| open_error(error.into()))?;
    let collection = service
        .with_alias(oo7::dbus::Service::DEFAULT_COLLECTION)
        .await
        .map_err(|error| open_error(error.into()))?;
    Ok(collection.map(Keyring::DBus))
}

fn open_error(error: oo7::Error) -> StorageError {
    match keyring_failure(&error) {
        crate::KeyringFailure::Other(_) => StorageError::Keyring(crate::KeyringFailure::Unavailable),
        failure => StorageError::Keyring(failure),
    }
}

pub(super) fn map_err(e: oo7::Error) -> StorageError {
    StorageError::Keyring(keyring_failure(&e))
}

pub(super) fn keyring_failure(error: &oo7::Error) -> crate::KeyringFailure {
    use oo7::dbus::{Error as DBus, ServiceError};
    match error {
        oo7::Error::DBus(DBus::Dismissed) => crate::KeyringFailure::UnlockCancelled,
        oo7::Error::DBus(DBus::Service(ServiceError::IsLocked(_))) => crate::KeyringFailure::Locked,
        oo7::Error::DBus(DBus::ZBus(zbus_error)) if names_missing_service(&zbus_error.to_string()) => {
            crate::KeyringFailure::Unavailable
        }
        other => crate::KeyringFailure::Other(other.to_string()),
    }
}

pub(super) fn names_missing_service(detail: &str) -> bool {
    [
        "ServiceUnknown",
        "NameHasNoOwner",
        "No such file or directory",
        "Connection refused",
    ]
    .iter()
    .any(|marker| detail.contains(marker))
}
