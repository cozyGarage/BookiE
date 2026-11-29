use std::collections::HashMap;

use async_trait::async_trait;
use secrecy::SecretString;

use super::{AuditSqlHashKey, secret_service};
use crate::StorageError;

#[async_trait]
pub(super) trait CredentialStore: Send + Sync {
    async fn store(&self, attrs: &HashMap<&'static str, String>, value: &str, label: &str) -> Result<(), StorageError>;
    async fn load(&self, attrs: &HashMap<&'static str, String>) -> Result<Option<SecretString>, StorageError>;
    async fn delete(&self, attrs: &HashMap<&'static str, String>) -> Result<(), StorageError>;
    async fn load_or_create_audit_sql_hash_key(&self) -> Result<AuditSqlHashKey, StorageError>;
}

pub(super) struct PlatformCredentialStore;

#[async_trait]
impl CredentialStore for PlatformCredentialStore {
    async fn store(&self, attrs: &HashMap<&'static str, String>, value: &str, label: &str) -> Result<(), StorageError> {
        secret_service::store(attrs, value, label).await
    }

    async fn load(&self, attrs: &HashMap<&'static str, String>) -> Result<Option<SecretString>, StorageError> {
        secret_service::load(attrs).await
    }

    async fn delete(&self, attrs: &HashMap<&'static str, String>) -> Result<(), StorageError> {
        secret_service::delete(attrs).await
    }

    async fn load_or_create_audit_sql_hash_key(&self) -> Result<AuditSqlHashKey, StorageError> {
        secret_service::load_or_create_audit_sql_hash_key().await
    }
}
