use std::collections::HashMap;

use secrecy::{ExposeSecret, SecretString};
use uuid::Uuid;

use crate::error::StorageError;

#[cfg_attr(target_os = "macos", path = "macos_keychain.rs")]
#[cfg_attr(not(target_os = "macos"), path = "secret_service.rs")]
mod secret_service;

#[path = "credential_store.rs"]
mod credential_store;
use credential_store::{CredentialStore, PlatformCredentialStore};

const KIND_DB_PASSWORD: &str = "db_password";
const KIND_SSH_PASSWORD: &str = "ssh_password";
const KIND_SSH_PASSPHRASE: &str = "ssh_passphrase";
const KIND_SSH_HOP_PASSWORD: &str = "ssh_hop_password";
const KIND_SSH_HOP_PASSPHRASE: &str = "ssh_hop_passphrase";
const KIND_MCP_TOKEN: &str = "mcp_token";
const KIND_AUDIT_SQL_HASH_KEY: &str = "audit_sql_hash_key";

pub(crate) struct AuditSqlHashKey {
    pub(crate) id: Uuid,
    pub(crate) key: SecretString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshHopSecretKind {
    Password,
    Passphrase,
}

impl SshHopSecretKind {
    fn attribute_value(self) -> &'static str {
        match self {
            Self::Password => KIND_SSH_HOP_PASSWORD,
            Self::Passphrase => KIND_SSH_HOP_PASSPHRASE,
        }
    }
}

pub async fn store_password(id: Uuid, password: &str, label: &str) -> Result<(), StorageError> {
    store_secret(id, KIND_DB_PASSWORD, password, label).await
}

pub async fn load_password(id: Uuid) -> Result<Option<SecretString>, StorageError> {
    load_secret(id, KIND_DB_PASSWORD).await
}

pub async fn delete_password(id: Uuid) -> Result<(), StorageError> {
    delete_secret(id, KIND_DB_PASSWORD).await
}

pub async fn store_ssh_password(id: Uuid, password: &str, label: &str) -> Result<(), StorageError> {
    store_secret(id, KIND_SSH_PASSWORD, password, label).await
}

pub async fn load_ssh_password(id: Uuid) -> Result<Option<SecretString>, StorageError> {
    load_secret(id, KIND_SSH_PASSWORD).await
}

pub async fn delete_ssh_password(id: Uuid) -> Result<(), StorageError> {
    delete_secret(id, KIND_SSH_PASSWORD).await
}

pub async fn store_ssh_passphrase(id: Uuid, passphrase: &str, label: &str) -> Result<(), StorageError> {
    store_secret(id, KIND_SSH_PASSPHRASE, passphrase, label).await
}

pub async fn load_ssh_passphrase(id: Uuid) -> Result<Option<SecretString>, StorageError> {
    load_secret(id, KIND_SSH_PASSPHRASE).await
}

pub async fn delete_ssh_passphrase(id: Uuid) -> Result<(), StorageError> {
    delete_secret(id, KIND_SSH_PASSPHRASE).await
}

pub async fn store_ssh_hop_password(
    connection_id: Uuid,
    hop_id: Uuid,
    credential_revision: u64,
    password: &str,
    label: &str,
) -> Result<(), StorageError> {
    store_secret_with_attrs(
        &attrs_for_hop(connection_id, hop_id, credential_revision, SshHopSecretKind::Password),
        password,
        label,
    )
    .await
}

pub async fn load_ssh_hop_password(
    connection_id: Uuid,
    hop_id: Uuid,
    credential_revision: u64,
) -> Result<Option<SecretString>, StorageError> {
    load_secret_with_attrs(&attrs_for_hop(
        connection_id,
        hop_id,
        credential_revision,
        SshHopSecretKind::Password,
    ))
    .await
}

pub async fn delete_ssh_hop_password(
    connection_id: Uuid,
    hop_id: Uuid,
    credential_revision: u64,
) -> Result<(), StorageError> {
    delete_secret_with_attrs(&attrs_for_hop(
        connection_id,
        hop_id,
        credential_revision,
        SshHopSecretKind::Password,
    ))
    .await
}

pub async fn store_ssh_hop_passphrase(
    connection_id: Uuid,
    hop_id: Uuid,
    credential_revision: u64,
    passphrase: &str,
    label: &str,
) -> Result<(), StorageError> {
    store_secret_with_attrs(
        &attrs_for_hop(connection_id, hop_id, credential_revision, SshHopSecretKind::Passphrase),
        passphrase,
        label,
    )
    .await
}

pub async fn load_ssh_hop_passphrase(
    connection_id: Uuid,
    hop_id: Uuid,
    credential_revision: u64,
) -> Result<Option<SecretString>, StorageError> {
    load_secret_with_attrs(&attrs_for_hop(
        connection_id,
        hop_id,
        credential_revision,
        SshHopSecretKind::Passphrase,
    ))
    .await
}

pub async fn delete_ssh_hop_passphrase(
    connection_id: Uuid,
    hop_id: Uuid,
    credential_revision: u64,
) -> Result<(), StorageError> {
    delete_secret_with_attrs(&attrs_for_hop(
        connection_id,
        hop_id,
        credential_revision,
        SshHopSecretKind::Passphrase,
    ))
    .await
}

pub async fn store_mcp_token(id: Uuid, plaintext: &str, label: &str) -> Result<(), StorageError> {
    store_secret(id, KIND_MCP_TOKEN, plaintext, label).await
}

pub async fn load_mcp_token(id: Uuid) -> Result<Option<SecretString>, StorageError> {
    load_secret(id, KIND_MCP_TOKEN).await
}

pub async fn delete_mcp_token(id: Uuid) -> Result<(), StorageError> {
    delete_secret(id, KIND_MCP_TOKEN).await
}

pub(crate) async fn load_or_create_audit_sql_hash_key() -> Result<AuditSqlHashKey, StorageError> {
    if let Some(key) = crate::test_state::with_memory(load_or_create_audit_sql_hash_key_in_memory) {
        return key;
    }
    PlatformCredentialStore.load_or_create_audit_sql_hash_key().await
}

fn load_or_create_audit_sql_hash_key_in_memory(
    memory: &mut crate::test_state::MemorySecrets,
) -> Result<AuditSqlHashKey, StorageError> {
    let attrs = attrs_for(Uuid::nil(), KIND_AUDIT_SQL_HASH_KEY);
    if let Some(value) = memory.load(&attrs) {
        return parse_audit_sql_hash_key(value.expose_secret());
    }
    let key = new_audit_sql_hash_key();
    memory.store(&attrs, &audit_sql_hash_key_value(&key));
    Ok(key)
}

async fn read_audit_sql_hash_key_file(path: &std::path::Path) -> Result<Option<AuditSqlHashKey>, StorageError> {
    let Some(bytes) = crate::file_access::read_bounded(path, 128).await? else {
        return Ok(None);
    };
    let value = std::str::from_utf8(&bytes)
        .map_err(|error| StorageError::Schema(format!("audit SQL hash key is not UTF-8: {error}")))?;
    parse_audit_sql_hash_key(value).map(Some)
}

async fn write_audit_sql_hash_key_file(path: &std::path::Path, key: &AuditSqlHashKey) -> Result<(), StorageError> {
    crate::file_access::write_atomically(path, audit_sql_hash_key_value(key).as_bytes()).await
}

fn audit_sql_hash_key_value(key: &AuditSqlHashKey) -> String {
    format!("{}:{}", key.id, key.key.expose_secret())
}

fn parse_audit_sql_hash_key(value: &str) -> Result<AuditSqlHashKey, StorageError> {
    let (id, key) = value
        .split_once(':')
        .ok_or_else(|| StorageError::Schema("audit SQL hash key is malformed".into()))?;
    let id = Uuid::parse_str(id).map_err(|_| StorageError::Schema("audit SQL hash key ID is malformed".into()))?;
    let bytes = hex::decode(key).map_err(|_| StorageError::Schema("audit SQL hash key is malformed".into()))?;
    let key: [u8; 32] = bytes
        .try_into()
        .map_err(|_| StorageError::Schema("audit SQL hash key must be 32 bytes".into()))?;
    Ok(AuditSqlHashKey {
        id,
        key: SecretString::new(hex::encode(key).into()),
    })
}

fn new_audit_sql_hash_key() -> AuditSqlHashKey {
    let mut key = [0; 32];
    key[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    AuditSqlHashKey {
        id: Uuid::new_v4(),
        key: SecretString::new(hex::encode(key).into()),
    }
}

async fn store_secret(id: Uuid, kind: &str, value: &str, label: &str) -> Result<(), StorageError> {
    store_secret_with_attrs(&attrs_for(id, kind), value, label).await
}

async fn store_secret_with_attrs(
    attrs: &HashMap<&'static str, String>,
    value: &str,
    label: &str,
) -> Result<(), StorageError> {
    if crate::test_state::with_memory(|memory| memory.store(attrs, value)).is_some() {
        return Ok(());
    }
    PlatformCredentialStore.store(attrs, value, label).await
}

async fn load_secret(id: Uuid, kind: &str) -> Result<Option<SecretString>, StorageError> {
    load_secret_with_attrs(&attrs_for(id, kind)).await
}

async fn load_secret_with_attrs(attrs: &HashMap<&'static str, String>) -> Result<Option<SecretString>, StorageError> {
    if let Some(value) = crate::test_state::with_memory(|memory| memory.load(attrs)) {
        return Ok(value);
    }
    PlatformCredentialStore.load(attrs).await
}

async fn delete_secret(id: Uuid, kind: &str) -> Result<(), StorageError> {
    delete_secret_with_attrs(&attrs_for(id, kind)).await
}

async fn delete_secret_with_attrs(attrs: &HashMap<&'static str, String>) -> Result<(), StorageError> {
    if crate::test_state::with_memory(|memory| memory.delete(attrs)).is_some() {
        return Ok(());
    }
    PlatformCredentialStore.delete(attrs).await
}

fn attrs_for(id: Uuid, kind: &str) -> HashMap<&'static str, String> {
    let mut m = HashMap::new();
    m.insert("xdg:schema", crate::secret_schema().to_string());
    m.insert("connection-id", id.to_string());
    m.insert("kind", kind.to_string());
    m
}

fn attrs_for_hop(
    connection_id: Uuid,
    hop_id: Uuid,
    credential_revision: u64,
    kind: SshHopSecretKind,
) -> HashMap<&'static str, String> {
    let mut attrs = attrs_for(connection_id, kind.attribute_value());
    attrs.insert("hop-id", hop_id.to_string());
    attrs.insert("credential-revision", credential_revision.to_string());
    attrs
}

#[cfg(any(target_os = "macos", test))]
fn keychain_identity(attrs: &HashMap<&'static str, String>) -> Result<(String, String), StorageError> {
    let schema = attrs
        .get("xdg:schema")
        .ok_or_else(|| StorageError::Schema("missing credential schema".into()))?;
    let sorted: std::collections::BTreeMap<_, _> = attrs.iter().filter(|(name, _)| **name != "xdg:schema").collect();
    Ok((schema.clone(), serde_json::to_string(&sorted)?))
}

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;
