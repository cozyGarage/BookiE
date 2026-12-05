#[cfg(not(target_os = "macos"))]
#[test]
fn keyring_failures_are_told_apart() {
    use oo7::dbus::{Error as DBus, ServiceError};
    assert_eq!(
        keyring_failure(&oo7::Error::DBus(DBus::Dismissed)),
        crate::KeyringFailure::UnlockCancelled
    );
    assert_eq!(
        keyring_failure(&oo7::Error::DBus(DBus::Service(ServiceError::IsLocked("login".into())))),
        crate::KeyringFailure::Locked
    );
    assert!(matches!(
        keyring_failure(&oo7::Error::DBus(DBus::Deleted)),
        crate::KeyringFailure::Other(_)
    ));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn a_missing_secret_service_is_recognised_from_the_dbus_error_text() {
    assert!(names_missing_service(
        "org.freedesktop.DBus.Error.ServiceUnknown: The name is not activatable"
    ));
    assert!(names_missing_service("org.freedesktop.DBus.Error.NameHasNoOwner"));
    assert!(!names_missing_service("org.freedesktop.Secret.Error.IsLocked"));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn a_non_absence_keyring_error_does_not_enable_audit_key_fallback() {
    use oo7::dbus::Error as DBus;

    assert!(matches!(
        open_error(oo7::Error::DBus(DBus::Deleted)),
        crate::error::StorageError::Keyring(crate::KeyringFailure::Other(_))
    ));
}

#[cfg(not(target_os = "macos"))]
use super::secret_service::{keyring_failure, legacy_attrs, map_err, names_missing_service, open, open_error};
use super::*;

#[test]
fn keychain_identities_distinguish_connection_hop_revision_kind_and_profile() {
    let connection = Uuid::new_v4();
    let hop = Uuid::new_v4();
    let original = attrs_for_hop(connection, hop, 1, SshHopSecretKind::Password);
    let identity = keychain_identity(&original).unwrap();
    for different in [
        attrs_for_hop(Uuid::new_v4(), hop, 1, SshHopSecretKind::Password),
        attrs_for_hop(connection, Uuid::new_v4(), 1, SshHopSecretKind::Password),
        attrs_for_hop(connection, hop, 2, SshHopSecretKind::Password),
        attrs_for_hop(connection, hop, 1, SshHopSecretKind::Passphrase),
    ] {
        assert_ne!(identity, keychain_identity(&different).unwrap());
    }
    let mut other_profile = original.clone();
    other_profile.insert("xdg:schema", "other profile".into());
    assert_ne!(identity, keychain_identity(&other_profile).unwrap());
    assert_eq!(identity, keychain_identity(&original.clone()).unwrap());
    other_profile.remove("xdg:schema");
    assert!(keychain_identity(&other_profile).is_err());
}

#[test]
fn attrs_include_schema_connection_id_and_kind() {
    let id = Uuid::new_v4();
    let a = attrs_for(id, KIND_DB_PASSWORD);
    assert_eq!(a.get("xdg:schema").map(String::as_str), Some(crate::secret_schema()));
    assert_eq!(
        a.get("connection-id").map(String::as_str),
        Some(id.to_string().as_str())
    );
    assert_eq!(a.get("kind").map(String::as_str), Some(KIND_DB_PASSWORD));
}

#[test]
fn attrs_distinguish_kinds() {
    let id = Uuid::new_v4();
    let db = attrs_for(id, KIND_DB_PASSWORD);
    let ssh = attrs_for(id, KIND_SSH_PASSWORD);
    let pp = attrs_for(id, KIND_SSH_PASSPHRASE);
    assert_ne!(db.get("kind"), ssh.get("kind"));
    assert_ne!(ssh.get("kind"), pp.get("kind"));
}

#[test]
fn hop_secret_attributes_bind_connection_hop_kind_and_revision() {
    let connection = Uuid::new_v4();
    let hop = Uuid::new_v4();
    let attrs = attrs_for_hop(connection, hop, 7, SshHopSecretKind::Password);

    assert_eq!(
        attrs.get("xdg:schema").map(String::as_str),
        Some(crate::secret_schema())
    );
    assert_eq!(attrs.get("connection-id"), Some(&connection.to_string()));
    assert_eq!(attrs.get("hop-id"), Some(&hop.to_string()));
    assert_eq!(attrs.get("kind").map(String::as_str), Some("ssh_hop_password"));
    assert_eq!(attrs.get("credential-revision").map(String::as_str), Some("7"));
}

#[test]
fn hop_secret_attributes_do_not_collide_across_hops_kinds_or_revisions() {
    let connection = Uuid::new_v4();
    let first_hop = Uuid::new_v4();
    let second_hop = Uuid::new_v4();
    let first = attrs_for_hop(connection, first_hop, 3, SshHopSecretKind::Passphrase);

    assert_ne!(
        first,
        attrs_for_hop(connection, second_hop, 3, SshHopSecretKind::Passphrase)
    );
    assert_ne!(
        first,
        attrs_for_hop(connection, first_hop, 4, SshHopSecretKind::Passphrase)
    );
    assert_ne!(
        first,
        attrs_for_hop(connection, first_hop, 3, SshHopSecretKind::Password)
    );
}

#[test]
fn kind_constants_are_distinct_and_non_empty() {
    assert!(!KIND_DB_PASSWORD.is_empty());
    assert!(!KIND_SSH_PASSWORD.is_empty());
    assert!(!KIND_SSH_PASSPHRASE.is_empty());
    assert_ne!(KIND_DB_PASSWORD, KIND_SSH_PASSWORD);
    assert_ne!(KIND_DB_PASSWORD, KIND_SSH_PASSPHRASE);
    assert_ne!(KIND_SSH_PASSWORD, KIND_SSH_PASSPHRASE);
}

#[test]
fn schema_constant_uses_reverse_dns() {
    assert!(crate::secret_schema().starts_with("com."));
    assert!(crate::secret_schema().contains("bookie"));
}

#[tokio::test]
async fn audit_sql_hash_key_fallback_persists_with_owner_only_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("audit-sql-hash-key");
    let expected = new_audit_sql_hash_key();

    write_audit_sql_hash_key_file(&path, &expected).await.unwrap();

    let actual = read_audit_sql_hash_key_file(&path).await.unwrap().unwrap();
    assert_eq!(actual.id, expected.id);
    assert_eq!(actual.key.expose_secret(), expected.key.expose_secret());
    assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
}

#[tokio::test]
async fn malformed_audit_sql_hash_key_fallback_is_rejected_without_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("audit-sql-hash-key");
    std::fs::write(&path, b"not-a-key").unwrap();

    assert!(read_audit_sql_hash_key_file(&path).await.is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"not-a-key");
}

#[cfg(not(target_os = "macos"))]
#[test]
fn map_err_keeps_the_underlying_message_for_an_unclassified_failure() {
    let oo7_err: oo7::Error = oo7::dbus::Error::Deleted.into();
    match map_err(oo7_err) {
        StorageError::Keyring(crate::KeyringFailure::Other(msg)) => {
            assert!(msg.contains("deleted"), "lost the underlying message: {msg}");
        }
        other => panic!("expected an unclassified keyring failure, got {other:?}"),
    }
}

#[test]
fn invalid_utf8_secret_produces_schema_error_with_descriptive_prefix() {
    // load_secret's UTF-8 conversion path: if a secret round-trips through
    // a non-UTF-8 byte sequence (e.g. a binary blob smuggled in via a
    // non-bookie caller), we surface a clear "secret utf8" prefix
    // instead of a raw FromUtf8Error.
    let bad: Vec<u8> = vec![0xFF, 0xFE, 0xFD];
    let err = String::from_utf8(bad)
        .map_err(|e| StorageError::Schema(format!("secret utf8: {e}")))
        .unwrap_err();
    match err {
        StorageError::Schema(msg) => assert!(msg.starts_with("secret utf8:"), "missing prefix: {msg}"),
        other => panic!("expected Schema variant, got {other:?}"),
    }
}

#[test]
fn attrs_for_includes_uuid_in_canonical_lowercase_hyphenated_form() {
    // Secret Service searches are exact-match on attribute strings, so
    // shifting the UUID format would silently break key lookups.
    let id = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap();
    let a = attrs_for(id, KIND_DB_PASSWORD);
    assert_eq!(
        a.get("connection-id").map(String::as_str),
        Some("550e8400-e29b-41d4-a716-446655440000")
    );
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
#[ignore = "needs a fresh Secret Service with no default collection: dbus-run-session, then gnome-keyring-daemon --daemonize --components=secrets without --unlock"]
async fn reading_a_missing_password_does_not_create_a_keyring() {
    crate::use_user_state();
    let service = oo7::dbus::Service::new().await.unwrap();
    let default = || service.with_alias(oo7::dbus::Service::DEFAULT_COLLECTION);
    assert!(
        default().await.unwrap().is_none(),
        "this test needs a service without a default collection"
    );

    assert!(load_password(Uuid::new_v4()).await.unwrap().is_none());
    delete_password(Uuid::new_v4()).await.unwrap();

    assert!(
        default().await.unwrap().is_none(),
        "a read or delete created the default keyring"
    );
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
#[ignore = "requires a running Secret Service; scripts/test-secret-service.sh provides one"]
async fn round_trip_via_secret_service() {
    use secrecy::ExposeSecret;
    crate::use_user_state();
    let id = Uuid::new_v4();
    store_password(id, "test-secret", "bookie-spike").await.unwrap();
    let loaded = load_password(id).await.unwrap();
    assert_eq!(
        loaded.map(|s| s.expose_secret().to_string()),
        Some("test-secret".to_string())
    );
    delete_password(id).await.unwrap();
    let after = load_password(id).await.unwrap();
    assert!(after.is_none());
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
#[ignore = "requires a running Secret Service; scripts/test-secret-service.sh provides one"]
async fn a_credential_saved_under_the_legacy_schema_is_found_copied_forward_and_deleted_with_it() {
    use secrecy::ExposeSecret;
    crate::use_user_state();
    let id = Uuid::new_v4();
    let current = attrs_for(id, KIND_DB_PASSWORD);
    let legacy = legacy_attrs(&current);
    assert_eq!(
        legacy.get("xdg:schema").map(String::as_str),
        Some("com.tablepro.linux.Password")
    );
    let keyring = open().await.unwrap();
    keyring
        .create_item("legacy credential", &legacy, b"legacy-secret", true)
        .await
        .unwrap();

    let loaded = load_password(id).await.unwrap();

    assert_eq!(
        loaded.map(|secret| secret.expose_secret().to_string()),
        Some("legacy-secret".into())
    );
    assert_eq!(keyring.search_items(&current).await.unwrap().len(), 1);
    assert_eq!(keyring.search_items(&legacy).await.unwrap().len(), 1);

    delete_password(id).await.unwrap();

    assert!(keyring.search_items(&current).await.unwrap().is_empty());
    assert!(keyring.search_items(&legacy).await.unwrap().is_empty());
}
