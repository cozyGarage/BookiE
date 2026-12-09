use thiserror::Error;

#[derive(Debug, Error)]
pub enum DriverError {
    #[error("connection refused")]
    ConnectionRefused,

    #[error("database file does not exist: {0}")]
    DatabaseFileNotFound(String),

    #[error("authentication failed")]
    AuthFailed,

    #[error("TLS handshake failed: {0}")]
    Tls(String),

    #[error("query failed: {message}")]
    Query {
        message: String,
        sqlstate: Option<String>,
        position: Option<usize>,
        hint: Option<String>,
    },

    #[error("connection closed unexpectedly")]
    Disconnected,

    #[error("the server ended the session: {reason}")]
    SessionEndedByServer { reason: String },

    #[error("the server ended the session and rolled back the transaction: {reason}")]
    TransactionRolledBackByServer { reason: String },

    #[error("connection is read-only; mutations are not permitted")]
    ReadOnly,

    #[error("policy denied: {0}")]
    PolicyDenied(String),

    #[error("unsupported operation: {0}")]
    Unsupported(String),

    #[error("driver internal error: {0}")]
    Internal(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("operation timed out")]
    TimedOut,

    #[error("row changed since it was loaded")]
    ConcurrentModification,

    #[error("operation outcome is unknown after interruption: {source}")]
    OperationOutcomeUnknown { source: Box<DriverError> },

    #[error("the connection was lost while committing")]
    CommitUnconfirmed(crate::CommitToken),

    #[error("integrated authentication failed: {0}")]
    IntegratedAuth(String),

    /// Returned by `Connection::execute_in_transaction` when one of the
    /// statements failed; the index identifies which statement (so the
    /// UI can highlight the offending row) and `source` carries the
    /// underlying driver error. Drivers return this only after confirmed
    /// rollback; an unconfirmed rollback uses
    /// [`DriverError::TransactionRollbackFailed`].
    #[error("transaction failed at statement {statement_index}: {source}")]
    Transaction {
        statement_index: usize,
        source: Box<DriverError>,
    },

    #[error("batch failed at statement {statement_index} after the statements before it were applied: {source}")]
    PartiallyApplied {
        statement_index: usize,
        source: Box<DriverError>,
    },

    #[error("transaction failed at statement {statement_index}: {source}; rollback also failed: {rollback_error}")]
    TransactionRollbackFailed {
        statement_index: usize,
        source: Box<DriverError>,
        rollback_error: Box<DriverError>,
    },
}

impl DriverError {
    pub fn is_disconnect(&self) -> bool {
        matches!(
            self,
            Self::Disconnected | Self::SessionEndedByServer { .. } | Self::TransactionRolledBackByServer { .. }
        )
    }

    pub fn non_atomic_batch_failure(statement_index: usize, source: DriverError) -> Self {
        let source = Box::new(source);
        if statement_index == 0 {
            Self::Transaction {
                statement_index,
                source,
            }
        } else {
            Self::PartiallyApplied {
                statement_index,
                source,
            }
        }
    }

    pub fn query(message: impl Into<String>) -> Self {
        Self::Query {
            message: message.into(),
            sqlstate: None,
            position: None,
            hint: None,
        }
    }

    pub fn has_sqlstate(&self, code: &str) -> bool {
        matches!(self, Self::Query { sqlstate: Some(state), .. } if state == code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_ended_by_the_server_counts_as_a_disconnect() {
        assert!(DriverError::Disconnected.is_disconnect());
        assert!(DriverError::SessionEndedByServer { reason: "25P03".into() }.is_disconnect());
        assert!(DriverError::TransactionRolledBackByServer { reason: "25P03".into() }.is_disconnect());
        assert!(!DriverError::TimedOut.is_disconnect());
    }

    #[test]
    fn has_sqlstate_matches_only_a_query_error_with_that_code() {
        let with = |state: Option<&str>| DriverError::Query {
            message: "m".into(),
            sqlstate: state.map(str::to_string),
            position: None,
            hint: None,
        };
        assert!(with(Some("57014")).has_sqlstate("57014"));
        assert!(!with(Some("57014")).has_sqlstate("70100"));
        assert!(!with(None).has_sqlstate("57014"));
        assert!(!DriverError::Cancelled.has_sqlstate("57014"));
    }
}
