use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("schema error: {0}")]
    Schema(String),

    #[error("audit journal is corrupt at record {seq}: {detail}")]
    JournalCorrupt { seq: u64, detail: String },

    #[error("an unresolved write outcome blocks this connection")]
    UnresolvedWrite,

    #[error("another write is still in flight for this connection")]
    WriteInFlight,

    #[error("this write outcome cannot be resolved: {0}")]
    ReconciliationRefused(String),

    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    #[error("history not initialised")]
    NotInitialised,

    #[error("query exceeds {limit} bytes (got {got})")]
    TooLarge { got: usize, limit: usize },

    #[error("not found")]
    NotFound,

    #[error("keyring: {0}")]
    Keyring(KeyringFailure),

    #[error("credential write failed ({store}); credential rollback failed ({restore})")]
    CredentialRollback {
        store: Box<StorageError>,
        restore: Box<StorageError>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyringFailure {
    #[error("no credential keyring is available")]
    Unavailable,
    #[error("the keyring is locked")]
    Locked,
    #[error("unlocking the keyring was cancelled")]
    UnlockCancelled,
    #[error("{0}")]
    Other(String),
}
