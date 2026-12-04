#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::{ConnectOptions, DriverError, ObjectWriteCapabilities, WriteCapability};
use secrecy::SecretString;

use crate::{connect, start_pg};

fn restricted_options(options: ConnectOptions) -> ConnectOptions {
    ConnectOptions {
        username: "write_caps_restricted".into(),
        password: SecretString::new("write-caps-password".to_string().into()),
        ..options
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn postgres_write_capabilities_distinguish_table_column_and_unknown_states() {
    let (_container, options) = start_pg().await;
    let admin = connect(options.clone()).await;
    admin
        .execute("DROP SCHEMA IF EXISTS write_caps_fixture CASCADE")
        .await
        .unwrap();
    admin
        .execute("DROP SCHEMA IF EXISTS write_caps_hidden CASCADE")
        .await
        .unwrap();
    admin
        .execute("DROP ROLE IF EXISTS write_caps_restricted")
        .await
        .unwrap();
    for statement in [
        "CREATE ROLE write_caps_restricted LOGIN PASSWORD 'write-caps-password'",
        "CREATE SCHEMA write_caps_fixture",
        "CREATE SCHEMA write_caps_hidden",
        "CREATE TABLE write_caps_fixture.read_only (id integer PRIMARY KEY)",
        "CREATE TABLE write_caps_fixture.invisible (id integer PRIMARY KEY)",
        "CREATE TABLE write_caps_fixture.writable (id integer PRIMARY KEY, label text)",
        "CREATE TABLE write_caps_fixture.partitioned (id integer) PARTITION BY RANGE (id)",
        "CREATE TABLE write_caps_fixture.partitioned_one PARTITION OF write_caps_fixture.partitioned FOR VALUES FROM (0) TO (10)",
        "CREATE TABLE write_caps_fixture.column_limited (id integer PRIMARY KEY, label text)",
        "CREATE TABLE write_caps_hidden.hidden_table (id integer PRIMARY KEY)",
        "INSERT INTO write_caps_fixture.column_limited (id, label) VALUES (1, 'before')",
        "CREATE VIEW write_caps_fixture.read_view AS SELECT id FROM write_caps_fixture.read_only",
        "CREATE MATERIALIZED VIEW write_caps_fixture.read_materialized AS SELECT id FROM write_caps_fixture.read_only",
        "GRANT USAGE ON SCHEMA write_caps_fixture TO write_caps_restricted",
        "GRANT SELECT ON write_caps_fixture.read_only, write_caps_fixture.writable, write_caps_fixture.partitioned, write_caps_fixture.column_limited, write_caps_fixture.read_view, write_caps_fixture.read_materialized TO write_caps_restricted",
        "GRANT INSERT, UPDATE, DELETE ON write_caps_fixture.writable TO write_caps_restricted",
        "GRANT INSERT (label), UPDATE (label) ON write_caps_fixture.column_limited TO write_caps_restricted",
    ] {
        admin
            .execute(statement)
            .await
            .unwrap_or_else(|error| panic!("{statement}: {error}"));
    }

    let restricted = connect(restricted_options(options)).await;
    let capabilities = [
        restricted
            .fetch_table_write_capabilities(Some("write_caps_fixture"), "read_only")
            .await
            .unwrap(),
        restricted
            .fetch_table_write_capabilities(Some("write_caps_fixture"), "writable")
            .await
            .unwrap(),
        restricted
            .fetch_table_write_capabilities(Some("write_caps_fixture"), "partitioned")
            .await
            .unwrap(),
        restricted
            .fetch_table_write_capabilities(Some("write_caps_fixture"), "column_limited")
            .await
            .unwrap(),
        restricted
            .fetch_table_write_capabilities(Some("write_caps_fixture"), "read_view")
            .await
            .unwrap(),
        restricted
            .fetch_table_write_capabilities(Some("write_caps_fixture"), "read_materialized")
            .await
            .unwrap(),
        restricted
            .fetch_table_write_capabilities(Some("write_caps_fixture"), "missing")
            .await
            .unwrap(),
        restricted
            .fetch_table_write_capabilities(Some("write_caps_fixture"), "invisible")
            .await
            .unwrap(),
        restricted
            .fetch_table_write_capabilities(Some("write_caps_hidden"), "hidden_table")
            .await
            .unwrap(),
    ];
    let denied_insert = restricted
        .execute("INSERT INTO write_caps_fixture.read_only (id) VALUES (1)")
        .await;
    let writable_insert = restricted
        .execute("INSERT INTO write_caps_fixture.writable (id, label) VALUES (1, 'before')")
        .await;
    let writable_update = restricted
        .execute("UPDATE write_caps_fixture.writable SET label = 'after' WHERE id = 1")
        .await;
    let writable_delete = restricted
        .execute("DELETE FROM write_caps_fixture.writable WHERE id = 1")
        .await;
    let allowed_column_update = restricted
        .execute("UPDATE write_caps_fixture.column_limited SET label = 'after' WHERE id = 1")
        .await;
    let denied_column_update = restricted
        .execute("UPDATE write_caps_fixture.column_limited SET id = 2 WHERE id = 1")
        .await;

    restricted.close().await.unwrap();
    admin.execute("DROP SCHEMA write_caps_fixture CASCADE").await.unwrap();
    admin.execute("DROP SCHEMA write_caps_hidden CASCADE").await.unwrap();
    admin.execute("DROP ROLE write_caps_restricted").await.unwrap();

    assert_eq!(
        capabilities,
        [
            ObjectWriteCapabilities {
                insert: WriteCapability::Denied,
                update: WriteCapability::Denied,
                delete: WriteCapability::Denied,
            },
            ObjectWriteCapabilities {
                insert: WriteCapability::Granted,
                update: WriteCapability::Granted,
                delete: WriteCapability::Granted,
            },
            ObjectWriteCapabilities {
                insert: WriteCapability::Denied,
                update: WriteCapability::Denied,
                delete: WriteCapability::Denied,
            },
            ObjectWriteCapabilities {
                insert: WriteCapability::ColumnLimited {
                    columns: vec!["label".into()],
                },
                update: WriteCapability::ColumnLimited {
                    columns: vec!["label".into()],
                },
                delete: WriteCapability::Denied,
            },
            ObjectWriteCapabilities::unknown(),
            ObjectWriteCapabilities::unknown(),
            ObjectWriteCapabilities::unknown(),
            ObjectWriteCapabilities::unknown(),
            ObjectWriteCapabilities::unknown(),
        ]
    );
    assert!(matches!(
        denied_insert,
        Err(DriverError::Query {
            sqlstate: Some(code),
            ..
        }) if code == "42501"
    ));
    assert!(writable_insert.is_ok(), "{writable_insert:?}");
    assert!(writable_update.is_ok(), "{writable_update:?}");
    assert!(writable_delete.is_ok(), "{writable_delete:?}");
    assert!(allowed_column_update.is_ok(), "{allowed_column_update:?}");
    assert!(matches!(
        denied_column_update,
        Err(DriverError::Query {
            sqlstate: Some(code),
            ..
        }) if code == "42501"
    ));
}
