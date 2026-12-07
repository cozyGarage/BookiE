use bookie_core::{ObjectWriteCapabilities, WriteCapability};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOperation {
    Insert,
    Update,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableWriteIntent {
    Insert { columns: Vec<String> },
    Update { columns: Vec<String> },
    Delete,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WriteCapabilityError {
    #[error("the current database role is not permitted to {operation} this table")]
    Denied { operation: &'static str },
    #[error("the current database role can {operation} only permitted columns; {column} is not permitted")]
    ColumnDenied { operation: &'static str, column: String },
    #[error(
        "the current database role has only column-level {operation} permission; choose at least one permitted column"
    )]
    ColumnsRequired { operation: &'static str },
    #[error("the database reported a column-limited {operation} capability that BookiE cannot safely apply")]
    UnsupportedColumnLimited { operation: &'static str },
}

pub fn capability_for(capabilities: &ObjectWriteCapabilities, operation: WriteOperation) -> &WriteCapability {
    match operation {
        WriteOperation::Insert => &capabilities.insert,
        WriteOperation::Update => &capabilities.update,
        WriteOperation::Delete => &capabilities.delete,
    }
}

pub fn operation_not_denied(capabilities: &ObjectWriteCapabilities, operation: WriteOperation) -> bool {
    match capability_for(capabilities, operation) {
        WriteCapability::Unknown | WriteCapability::Granted => true,
        WriteCapability::Denied => false,
        WriteCapability::ColumnLimited { columns } => operation != WriteOperation::Delete && !columns.is_empty(),
    }
}

pub fn column_not_denied(capability: &WriteCapability, column: &str) -> bool {
    match capability {
        WriteCapability::Unknown | WriteCapability::Granted => true,
        WriteCapability::Denied => false,
        WriteCapability::ColumnLimited { columns } => columns.iter().any(|allowed| allowed == column),
    }
}

pub fn validate_intent(
    capabilities: &ObjectWriteCapabilities,
    intent: &TableWriteIntent,
) -> Result<(), WriteCapabilityError> {
    let (operation, columns): (Option<WriteOperation>, &[String]) = match intent {
        TableWriteIntent::Insert { columns } => (Some(WriteOperation::Insert), columns),
        TableWriteIntent::Update { columns } => (Some(WriteOperation::Update), columns),
        TableWriteIntent::Delete => (Some(WriteOperation::Delete), &[]),
        TableWriteIntent::Other => (None, &[]),
    };
    let Some(operation) = operation else {
        return Ok(());
    };
    let capability = capability_for(capabilities, operation);
    let label = match operation {
        WriteOperation::Insert => "insert",
        WriteOperation::Update => "update",
        WriteOperation::Delete => "delete",
    };
    match capability {
        WriteCapability::Unknown | WriteCapability::Granted => Ok(()),
        WriteCapability::Denied => Err(WriteCapabilityError::Denied { operation: label }),
        WriteCapability::ColumnLimited { columns: allowed } => {
            if operation == WriteOperation::Delete {
                return Err(WriteCapabilityError::UnsupportedColumnLimited { operation: label });
            }
            if columns.is_empty() {
                return Err(WriteCapabilityError::ColumnsRequired { operation: label });
            }
            columns
                .iter()
                .find(|column| !allowed.iter().any(|name| name == *column))
                .map_or(Ok(()), |column| {
                    Err(WriteCapabilityError::ColumnDenied {
                        operation: label,
                        column: column.clone(),
                    })
                })
        }
    }
}

pub fn capability_label(capability: &WriteCapability) -> &'static str {
    match capability {
        WriteCapability::Unknown => "unknown",
        WriteCapability::Denied => "denied",
        WriteCapability::Granted => "granted",
        WriteCapability::ColumnLimited { .. } => "column-limited",
    }
}

#[cfg(test)]
#[path = "write_capabilities_tests.rs"]
mod tests;
