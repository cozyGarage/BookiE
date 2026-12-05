use super::*;

#[test]
fn undecodable_cell_cannot_be_bound_as_null() {
    for value in [Value::Undecodable("GEOMETRY".into()), Value::TextBytes(vec![0xff])] {
        assert!(matches!(
            bind_mysql_params(sqlx::query(sqlx::AssertSqlSafe("SELECT ?")), &[value]),
            Err(DriverError::Unsupported(_))
        ));
    }
}

#[test]
fn unexpected_io_eof_is_reported_as_disconnected() {
    let error = sqlx::Error::Io(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "server closed the connection",
    ));
    assert!(matches!(map_sqlx_error(error), DriverError::Disconnected));
}

#[test]
fn a_tls_certificate_failure_wrapped_in_io_remains_a_tls_error() {
    #[derive(Debug)]
    struct CertificateNameMismatch;

    impl std::fmt::Display for CertificateNameMismatch {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("invalid peer certificate: NotValidForName")
        }
    }

    impl std::error::Error for CertificateNameMismatch {}

    #[derive(Debug)]
    struct ClosedTlsHandshake(CertificateNameMismatch);

    impl std::fmt::Display for ClosedTlsHandshake {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("connection closed unexpectedly")
        }
    }

    impl std::error::Error for ClosedTlsHandshake {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    let error = sqlx::Error::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        ClosedTlsHandshake(CertificateNameMismatch),
    ));
    assert!(matches!(map_sqlx_error(error), DriverError::Tls(message) if message.contains("certificate")));
}

#[test]
fn connection_refusal_remains_distinct_from_disconnection() {
    let error = sqlx::Error::Io(std::io::Error::new(
        std::io::ErrorKind::ConnectionRefused,
        "connection refused",
    ));
    assert!(matches!(map_sqlx_error(error), DriverError::ConnectionRefused));
}

#[test]
fn structure_metadata_declarations_match_the_connection_impl() {
    let d = MysqlDriver;
    let source = include_str!("lib.rs");
    assert!(d.supports_index_metadata());
    assert!(d.supports_foreign_key_metadata());
    assert!(source.contains(&["async fn ", "fetch_indexes("].concat()));
    assert!(source.contains(&["async fn ", "fetch_foreign_keys("].concat()));
}

#[test]
fn driver_metadata() {
    let d = MysqlDriver;
    assert_eq!(d.id(), "mysql");
    assert_eq!(d.display_name(), "MySQL");
    assert_eq!(d.default_port(), 3306);
    assert_eq!(d.default_database(), "mysql");
    assert_eq!(d.default_username(), "root");
    assert!(d.supports_client_tls_auth());
}

#[test]
fn map_io_refused_returns_connection_refused() {
    let err = sqlx::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));
    assert!(matches!(map_sqlx_error(err), DriverError::ConnectionRefused));
}

#[test]
fn a_pool_startup_timeout_is_not_mapped_as_an_established_disconnect() {
    assert!(matches!(
        map_sqlx_connect_error(sqlx::Error::PoolTimedOut),
        DriverError::ConnectionRefused
    ));
    assert!(matches!(
        map_sqlx_error(sqlx::Error::PoolTimedOut),
        DriverError::Disconnected
    ));
    assert!(matches!(
        map_sqlx_connect_error(sqlx::Error::PoolClosed),
        DriverError::Disconnected
    ));
}

#[test]
fn only_unsupported_read_only_transaction_errors_use_the_policy_fallback() {
    assert!(unsupported_read_only_transaction_error_number(1064));
    assert!(unsupported_read_only_transaction_error_number(1193));
    assert!(!unsupported_read_only_transaction_error_number(1044));
    assert!(!unsupported_read_only_transaction_error_number(1227));
    assert!(!unsupported_read_only_transaction_error_number(1231));
}

#[test]
fn quote_ident_doubles_embedded_backticks() {
    assert_eq!(bookie_core::sql_dialect::quote_ident("mysql", "users"), "`users`");
    assert_eq!(bookie_core::sql_dialect::quote_ident("mysql", "My Table"), "`My Table`");
    assert_eq!(
        bookie_core::sql_dialect::quote_ident("mysql", "evil`; DROP TABLE x; --"),
        "`evil``; DROP TABLE x; --`"
    );
}

fn connect_opts_with_client_tls(mode: bookie_core::TlsMode) -> ConnectOptions {
    ConnectOptions {
        host: "db.corp.example".into(),
        port: 3306,
        tls: bookie_core::TlsConfig {
            mode,
            client_cert: Some(std::path::PathBuf::from("/tmp/bookie-client.crt")),
            client_key: Some(std::path::PathBuf::from("/tmp/bookie-client.key")),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn mysql_url_query(mysql_opts: &MySqlConnectOptions) -> Vec<(String, String)> {
    use sqlx::ConnectOptions as _;
    mysql_opts
        .to_url_lossy()
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

fn mysql_url_has_client_tls_material(mysql_opts: &MySqlConnectOptions) -> bool {
    mysql_url_query(mysql_opts)
        .iter()
        .any(|(key, _)| key == "ssl-cert" || key == "ssl-key")
}

#[test]
fn disabled_tls_ignores_saved_client_cert_and_key() {
    let mysql_opts = mysql_connect_options(&connect_opts_with_client_tls(bookie_core::TlsMode::Disabled));
    let query = mysql_url_query(&mysql_opts);
    assert!(
        query
            .iter()
            .any(|(key, value)| key == "ssl-mode" && value == "DISABLED")
    );
    assert!(!mysql_url_has_client_tls_material(&mysql_opts));
}

#[test]
fn prefer_and_require_tls_still_apply_saved_client_cert_and_key() {
    for mode in [bookie_core::TlsMode::Prefer, bookie_core::TlsMode::Require] {
        let mysql_opts = mysql_connect_options(&connect_opts_with_client_tls(mode));
        assert!(mysql_url_has_client_tls_material(&mysql_opts));
    }
}

/// H1: a tunnelled connection must dial the forwarded local socket but
/// keep verifying TLS against the real service hostname, not 127.0.0.1
/// -- exactly the pattern PostgreSQL's driver already uses.
#[test]
fn a_tunnelled_connection_dials_the_forwarded_socket_and_verifies_the_service_hostname() {
    let directory = std::path::PathBuf::from("/tmp/bookie-ssh-abc123");
    let opts = ConnectOptions {
        host: "127.0.0.1".into(),
        port: 54321,
        service_endpoint: Some(("db.corp.example".into(), 3306)),
        forwarded_socket_dir: Some(directory.clone()),
        ..Default::default()
    };
    let mysql_opts = mysql_connect_options(&opts);
    assert_eq!(mysql_opts.get_host(), "db.corp.example");
    assert_eq!(mysql_opts.get_port(), 3306);
    assert_eq!(mysql_opts.get_socket(), Some(&directory.join(FORWARDED_SOCKET_NAME)));
}

#[test]
fn a_refused_plaintext_password_exchange_is_a_policy_refusal_naming_the_fix() {
    let message = "refusing to send the password without TLS: set TLS to Require or Verify full, or connect through a local socket";
    let mapped = map_sqlx_error(sqlx::Error::Configuration(message.into()));
    assert!(
        matches!(&mapped, DriverError::PolicyDenied(text) if text == message),
        "{mapped:?}"
    );
    let other = map_sqlx_error(sqlx::Error::Configuration("unrelated option".into()));
    assert!(matches!(other, DriverError::Internal(_)), "{other:?}");
}

#[test]
fn the_driver_declares_how_an_import_updates_existing_rows() {
    assert_eq!(
        MysqlDriver.capabilities().import_upsert,
        bookie_core::ImportUpsertStyle::OnDuplicateKey
    );
}

#[test]
fn the_driver_declares_value_search() {
    assert!(MysqlDriver.capabilities().supports_value_search);
}

#[test]
fn use_statements_are_recognized_alone_and_inside_batches() {
    for sql in [
        "USE other_db",
        "use `other_db`",
        "  USE other_db;",
        "SELECT 1; USE other_db",
        "USE`other_db`",
        "use\nother_db",
        "/* switch */ USE other_db",
        "-- switch\nUSE other_db",
    ] {
        assert!(contains_use_statement(sql), "{sql}");
    }
    for sql in [
        "SELECT 1",
        "SELECT 'use x'",
        "CALL use_it()",
        "INSERT INTO used VALUES (1)",
        "SELECT * FROM use_log",
        "-- USE other_db\nSELECT 1",
        "/* USE other_db */ SELECT 1",
    ] {
        assert!(!contains_use_statement(sql), "{sql}");
    }
}

#[test]
fn a_text_column_default_is_reported_as_a_plain_quoted_literal() {
    for (raw, expected) in [("", "''"), ("it's", "'it''s'"), ("007", "'007'")] {
        assert_eq!(
            default_expression(Some(raw.into()), "varchar(20)", "", false).as_deref(),
            Some(expected),
            "{raw:?}"
        );
    }
    assert_eq!(
        default_expression(Some("0".into()), "int", "", false).as_deref(),
        Some("0")
    );
    assert_eq!(default_expression(None, "varchar(20)", "", false), None);
}
