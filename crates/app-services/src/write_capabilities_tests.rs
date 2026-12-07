use bookie_core::{ObjectWriteCapabilities, WriteCapability};

use super::{
    TableWriteIntent, WriteCapabilityError, WriteOperation, column_not_denied, operation_not_denied, validate_intent,
};

fn limited(columns: &[&str]) -> WriteCapability {
    WriteCapability::ColumnLimited {
        columns: columns.iter().map(|column| (*column).to_string()).collect(),
    }
}

fn capabilities(insert: WriteCapability, update: WriteCapability, delete: WriteCapability) -> ObjectWriteCapabilities {
    ObjectWriteCapabilities { insert, update, delete }
}

fn columns(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_string()).collect()
}

#[test]
fn unknown_and_granted_never_block_a_write() {
    for capability in [WriteCapability::Unknown, WriteCapability::Granted] {
        let all = capabilities(capability.clone(), capability.clone(), capability.clone());
        for intent in [
            TableWriteIntent::Insert {
                columns: columns(&["a"]),
            },
            TableWriteIntent::Update {
                columns: columns(&["a"]),
            },
            TableWriteIntent::Delete,
            TableWriteIntent::Other,
        ] {
            assert_eq!(validate_intent(&all, &intent), Ok(()), "{capability:?} {intent:?}");
        }
    }
}

#[test]
fn a_denied_operation_is_refused_and_other_statements_are_not_checked() {
    let denied = capabilities(
        WriteCapability::Denied,
        WriteCapability::Denied,
        WriteCapability::Denied,
    );
    assert_eq!(
        validate_intent(
            &denied,
            &TableWriteIntent::Update {
                columns: columns(&["a"])
            }
        ),
        Err(WriteCapabilityError::Denied { operation: "update" })
    );
    assert_eq!(
        validate_intent(&denied, &TableWriteIntent::Delete),
        Err(WriteCapabilityError::Denied { operation: "delete" })
    );
    assert_eq!(validate_intent(&denied, &TableWriteIntent::Other), Ok(()));
    assert!(!operation_not_denied(&denied, WriteOperation::Insert));
}

#[test]
fn column_limited_writes_must_name_only_permitted_columns() {
    let limited_caps = capabilities(limited(&["name"]), limited(&["name", "note"]), limited(&["name"]));
    assert_eq!(
        validate_intent(
            &limited_caps,
            &TableWriteIntent::Update {
                columns: columns(&["note", "name"])
            }
        ),
        Ok(())
    );
    assert_eq!(
        validate_intent(
            &limited_caps,
            &TableWriteIntent::Update {
                columns: columns(&["name", "secret"])
            }
        ),
        Err(WriteCapabilityError::ColumnDenied {
            operation: "update",
            column: "secret".into()
        })
    );
    assert_eq!(
        validate_intent(&limited_caps, &TableWriteIntent::Insert { columns: Vec::new() }),
        Err(WriteCapabilityError::ColumnsRequired { operation: "insert" })
    );
    assert_eq!(
        validate_intent(&limited_caps, &TableWriteIntent::Delete),
        Err(WriteCapabilityError::UnsupportedColumnLimited { operation: "delete" })
    );
    assert!(!operation_not_denied(&limited_caps, WriteOperation::Delete));
    assert!(operation_not_denied(&limited_caps, WriteOperation::Update));
    assert!(!operation_not_denied(
        &capabilities(limited(&[]), WriteCapability::Unknown, WriteCapability::Unknown),
        WriteOperation::Insert
    ));
}

#[test]
fn column_checks_match_names_exactly() {
    assert!(column_not_denied(&WriteCapability::Unknown, "any"));
    assert!(column_not_denied(&WriteCapability::Granted, "any"));
    assert!(!column_not_denied(&WriteCapability::Denied, "any"));
    assert!(column_not_denied(&limited(&["name"]), "name"));
    assert!(!column_not_denied(&limited(&["name"]), "Name"));
    assert!(!column_not_denied(&limited(&["name"]), "name "));
}
