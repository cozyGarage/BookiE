#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::{ConnectOptions, DatabaseDriver, TlsConfig, Value};
use drivers_postgres::PgDriver;
use testcontainers::ImageExt;
use testcontainers_modules::postgres::Postgres as PostgresImage;
use testcontainers_modules::testcontainers::runners::AsyncRunner;

// This verifies the server constraint behind ADR 0015; it does not implement snapshots.
#[tokio::test]
#[ignore = "requires docker"]
async fn template_copy_does_not_preserve_database_owner_acl_or_settings() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let options = ConnectOptions {
        host,
        port,
        database: "postgres".into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let admin = PgDriver.connect(options).await.unwrap();
    for sql in [
        "CREATE ROLE snapshot_owner LOGIN",
        "CREATE ROLE snapshot_reader LOGIN",
        "CREATE DATABASE snapshot_source OWNER snapshot_owner",
        "GRANT CONNECT ON DATABASE snapshot_source TO snapshot_reader WITH GRANT OPTION",
        "ALTER DATABASE snapshot_source SET statement_timeout = '17s'",
        "ALTER ROLE snapshot_reader IN DATABASE snapshot_source SET work_mem = '12MB'",
        "CREATE DATABASE snapshot_copy TEMPLATE snapshot_source",
    ] {
        admin.execute(sql).await.unwrap();
    }
    let result = admin.query("SELECT d.datname::text, pg_catalog.pg_get_userbyid(d.datdba)::text, COALESCE(pg_catalog.has_database_privilege('snapshot_reader', d.oid, 'CONNECT WITH GRANT OPTION'), false), COALESCE(array_to_string(s.setconfig, ','), '')::text FROM pg_catalog.pg_database d LEFT JOIN pg_catalog.pg_db_role_setting s ON s.setdatabase = d.oid AND s.setrole = 0 WHERE d.datname IN ('snapshot_source', 'snapshot_copy') ORDER BY d.datname").await.unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![
                Value::Text("snapshot_copy".into()),
                Value::Text("postgres".into()),
                Value::Bool(false),
                Value::Text("".into())
            ],
            vec![
                Value::Text("snapshot_source".into()),
                Value::Text("snapshot_owner".into()),
                Value::Bool(true),
                Value::Text("statement_timeout=17s".into())
            ],
        ]
    );
    let per_role = admin.query("SELECT d.datname::text, pg_catalog.pg_get_userbyid(s.setrole)::text, array_to_string(s.setconfig, ',')::text FROM pg_catalog.pg_database d JOIN pg_catalog.pg_db_role_setting s ON s.setdatabase = d.oid WHERE d.datname IN ('snapshot_source', 'snapshot_copy') AND s.setrole <> 0 ORDER BY d.datname").await.unwrap();
    assert_eq!(
        per_role.rows,
        vec![vec![
            Value::Text("snapshot_source".into()),
            Value::Text("snapshot_reader".into()),
            Value::Text("work_mem=12MB".into()),
        ]]
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn template_copy_refuses_an_active_source_session() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let options = ConnectOptions {
        host,
        port,
        database: "postgres".into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let admin = PgDriver.connect(options.clone()).await.unwrap();
    admin.execute("CREATE DATABASE snapshot_busy").await.unwrap();
    let mut source_options = options;
    source_options.database = "snapshot_busy".into();
    let source = PgDriver.connect(source_options).await.unwrap();
    assert!(
        admin
            .execute("CREATE DATABASE snapshot_copy TEMPLATE snapshot_busy")
            .await
            .is_err()
    );
    let result = admin
        .query("SELECT count(*)::bigint FROM pg_catalog.pg_database WHERE datname = 'snapshot_copy'")
        .await
        .unwrap();
    assert_eq!(result.rows, vec![vec![Value::Int(0)]]);
    drop(source);
}
