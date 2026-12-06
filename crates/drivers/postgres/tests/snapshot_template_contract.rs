#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use async_trait::async_trait;
use bookie_core::{
    ConnectOptions, DatabaseDriver, DatabaseSnapshotDispatch, DatabaseSnapshotObjectKind, DriverError,
    OperationControl, TlsConfig, Value,
};
use chrono::Utc;
use drivers_postgres::PgDriver;
use testcontainers::ImageExt;
use testcontainers_modules::postgres::Postgres as PostgresImage;
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use uuid::Uuid;

struct SnapshotDispatch;

#[async_trait]
impl DatabaseSnapshotDispatch for SnapshotDispatch {
    async fn mark_dispatched(&self) -> Result<(), DriverError> {
        Ok(())
    }
}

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
    let source = PgDriver.connect(source_options.clone()).await.unwrap();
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

#[tokio::test]
#[ignore = "requires docker"]
async fn snapshot_preflight_requires_createdb_and_source_template_authority() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let admin_options = ConnectOptions {
        host: host.clone(),
        port,
        database: "postgres".into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let admin = PgDriver.connect(admin_options.clone()).await.unwrap();
    for sql in [
        "CREATE ROLE snapshot_owner LOGIN",
        "CREATE ROLE snapshot_creator LOGIN CREATEDB PASSWORD 'snapshot-secret'",
        "CREATE DATABASE snapshot_owned OWNER snapshot_owner",
        "CREATE DATABASE snapshot_template OWNER snapshot_owner IS_TEMPLATE true",
    ] {
        admin.execute(sql).await.unwrap();
    }
    let mut owned_options = admin_options.clone();
    owned_options.database = "snapshot_owned".into();
    owned_options.username = "snapshot_creator".into();
    owned_options.password = secrecy::SecretString::new("snapshot-secret".to_string().into());
    let owned = PgDriver.connect(owned_options).await.unwrap();
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    let mut owned_session = owned.open_database_snapshot_session(&control).await.unwrap();
    let owned_preflight = owned_session.preflight(&control).await.unwrap();
    assert!(!owned_preflight.can_create);
    assert_eq!(owned_preflight.active_session_count, Some(1));
    owned_session.close().await.unwrap();
    drop(owned);

    let mut template_options = admin_options;
    template_options.database = "snapshot_template".into();
    template_options.username = "snapshot_creator".into();
    template_options.password = secrecy::SecretString::new("snapshot-secret".to_string().into());
    let template = PgDriver.connect(template_options).await.unwrap();
    let mut template_session = template.open_database_snapshot_session(&control).await.unwrap();
    let template_preflight = template_session.preflight(&control).await.unwrap();
    assert!(!template_preflight.can_create);
    assert!(!template_preflight.can_restore);
    assert_eq!(template_preflight.active_session_count, Some(1));
    template.close().await.unwrap();
    let idle_without_owner_authority = template_session.preflight(&control).await.unwrap();
    assert!(!idle_without_owner_authority.can_create);
    assert!(!idle_without_owner_authority.can_restore);
    assert_eq!(idle_without_owner_authority.active_session_count, Some(0));
    admin.execute("GRANT snapshot_owner TO snapshot_creator").await.unwrap();
    let idle_preflight = template_session.preflight(&control).await.unwrap();
    assert!(idle_preflight.can_create);
    assert!(idle_preflight.can_restore);
    assert_eq!(idle_preflight.active_session_count, Some(0));
    template_session.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires docker"]
async fn snapshot_creation_preserves_database_owner_grants_and_settings() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let admin_options = ConnectOptions {
        host: host.clone(),
        port,
        database: "postgres".into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let admin = PgDriver.connect(admin_options.clone()).await.unwrap();
    for sql in [
        "CREATE ROLE snapshot_owner LOGIN",
        "CREATE ROLE snapshot_reader LOGIN",
        "CREATE DATABASE snapshot_source OWNER snapshot_owner",
        "GRANT CONNECT ON DATABASE snapshot_source TO snapshot_reader WITH GRANT OPTION",
        "ALTER DATABASE snapshot_source SET statement_timeout = '17s'",
        "ALTER DATABASE snapshot_source SET search_path = \"$user\", public, 'odd,name'",
        "ALTER ROLE snapshot_reader IN DATABASE snapshot_source SET work_mem = '12MB'",
        "ALTER ROLE snapshot_reader IN DATABASE snapshot_source SET search_path = app, public",
    ] {
        admin.execute(sql).await.unwrap();
    }
    let mut source_options = admin_options.clone();
    source_options.database = "snapshot_source".into();
    let source = PgDriver.connect(source_options).await.unwrap();
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    let mut session = source.open_database_snapshot_session(&control).await.unwrap();
    let identity = session.identity().clone();
    let metadata = session.capture_metadata(&control).await.unwrap();
    let snapshot_name = session
        .generated_name(DatabaseSnapshotObjectKind::Snapshot, Uuid::new_v4(), Utc::now())
        .unwrap();
    source.close().await.unwrap();
    session
        .create(&snapshot_name, &metadata, &control, &SnapshotDispatch)
        .await
        .unwrap();
    let mut snapshot_options = admin_options.clone();
    snapshot_options.database = snapshot_name;
    let snapshot = PgDriver.connect(snapshot_options).await.unwrap();
    let mut snapshot_session = snapshot.open_database_snapshot_session(&control).await.unwrap();
    assert_eq!(snapshot_session.identity().server_identity, identity.server_identity);
    let copied_metadata = snapshot_session.capture_metadata(&control).await.unwrap();
    assert_eq!(copied_metadata, metadata);
    snapshot_session.close().await.unwrap();
    snapshot.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires docker"]
async fn concurrent_snapshot_mutations_never_exceed_the_server_limit() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let admin_options = ConnectOptions {
        host,
        port,
        database: "postgres".into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let admin = PgDriver.connect(admin_options.clone()).await.unwrap();
    admin.execute("CREATE DATABASE snapshot_source").await.unwrap();
    admin.close().await.unwrap();

    let control = OperationControl::with_timeout(Duration::from_secs(60));
    let mut source_options = admin_options.clone();
    source_options.database = "snapshot_source".into();
    let source = PgDriver.connect(source_options.clone()).await.unwrap();
    let mut setup_session = source.open_database_snapshot_session(&control).await.unwrap();
    let metadata = setup_session.capture_metadata(&control).await.unwrap();
    source.close().await.unwrap();

    let mut initial_names = Vec::new();
    for _ in 0..4 {
        let name = setup_session
            .generated_name(DatabaseSnapshotObjectKind::Snapshot, Uuid::new_v4(), Utc::now())
            .unwrap();
        setup_session
            .create(&name, &metadata, &control, &SnapshotDispatch)
            .await
            .unwrap();
        initial_names.push(name);
    }
    setup_session.close().await.unwrap();

    let first_connection = PgDriver.connect(source_options.clone()).await.unwrap();
    let second_connection = PgDriver.connect(source_options).await.unwrap();
    let mut first = first_connection.open_database_snapshot_session(&control).await.unwrap();
    let mut second = second_connection
        .open_database_snapshot_session(&control)
        .await
        .unwrap();
    first_connection.close().await.unwrap();
    second_connection.close().await.unwrap();
    let first_metadata = first.capture_metadata(&control).await.unwrap();
    let second_metadata = second.capture_metadata(&control).await.unwrap();
    let first_name = first
        .generated_name(DatabaseSnapshotObjectKind::Snapshot, Uuid::new_v4(), Utc::now())
        .unwrap();
    let second_name = second
        .generated_name(DatabaseSnapshotObjectKind::Snapshot, Uuid::new_v4(), Utc::now())
        .unwrap();

    let (first_result, second_result) = tokio::join!(
        first.create(&first_name, &first_metadata, &control, &SnapshotDispatch),
        second.create(&second_name, &second_metadata, &control, &SnapshotDispatch),
    );
    assert_ne!(first_result.is_ok(), second_result.is_ok());

    let remaining = first.list(&control).await.unwrap();
    assert_eq!(
        remaining
            .iter()
            .filter(|object| object.kind == DatabaseSnapshotObjectKind::Snapshot)
            .count(),
        5
    );

    first
        .delete(&initial_names[3], &control, &SnapshotDispatch)
        .await
        .unwrap();
    let first_staging = first
        .generated_name(DatabaseSnapshotObjectKind::Staging, Uuid::new_v4(), Utc::now())
        .unwrap();
    let second_staging = second
        .generated_name(DatabaseSnapshotObjectKind::Staging, Uuid::new_v4(), Utc::now())
        .unwrap();
    let first_safety_copy = first
        .generated_name(DatabaseSnapshotObjectKind::SafetyCopy, Uuid::new_v4(), Utc::now())
        .unwrap();
    let second_safety_copy = second
        .generated_name(DatabaseSnapshotObjectKind::SafetyCopy, Uuid::new_v4(), Utc::now())
        .unwrap();
    first
        .stage_restore(
            &initial_names[0],
            &first_staging,
            &first_metadata,
            &control,
            &SnapshotDispatch,
        )
        .await
        .unwrap();
    second
        .stage_restore(
            &initial_names[0],
            &second_staging,
            &second_metadata,
            &control,
            &SnapshotDispatch,
        )
        .await
        .unwrap();
    let (first_preserve, second_preserve) = tokio::join!(
        first.preserve_live_database("snapshot_source", &first_safety_copy, &control, &SnapshotDispatch,),
        second.preserve_live_database("snapshot_source", &second_safety_copy, &control, &SnapshotDispatch,),
    );
    assert_ne!(first_preserve.is_ok(), second_preserve.is_ok());
    let remaining = first.list(&control).await.unwrap();
    assert_eq!(
        remaining
            .iter()
            .filter(|object| {
                matches!(
                    object.kind,
                    DatabaseSnapshotObjectKind::Snapshot | DatabaseSnapshotObjectKind::SafetyCopy
                )
            })
            .count(),
        5
    );
    first.close().await.unwrap();
    second.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires docker"]
async fn staged_restore_restores_rows_and_metadata_while_preserving_the_live_database() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let admin_options = ConnectOptions {
        host: host.clone(),
        port,
        database: "postgres".into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let admin = PgDriver.connect(admin_options.clone()).await.unwrap();
    for sql in [
        "CREATE ROLE snapshot_owner LOGIN",
        "CREATE ROLE snapshot_reader LOGIN",
        "CREATE DATABASE snapshot_source OWNER snapshot_owner",
        "GRANT CONNECT ON DATABASE snapshot_source TO snapshot_reader WITH GRANT OPTION",
        "ALTER DATABASE snapshot_source SET statement_timeout = '17s'",
        "ALTER ROLE snapshot_reader IN DATABASE snapshot_source SET work_mem = '12MB'",
    ] {
        admin.execute(sql).await.unwrap();
    }
    let mut source_options = admin_options.clone();
    source_options.database = "snapshot_source".into();
    let source = PgDriver.connect(source_options.clone()).await.unwrap();
    source
        .execute("CREATE TABLE snapshot_rows (id integer PRIMARY KEY, value text NOT NULL)")
        .await
        .unwrap();
    source
        .execute("INSERT INTO snapshot_rows (id, value) VALUES (1, 'before')")
        .await
        .unwrap();
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    let mut session = source.open_database_snapshot_session(&control).await.unwrap();
    let metadata = session.capture_metadata(&control).await.unwrap();
    let snapshot = session
        .generated_name(DatabaseSnapshotObjectKind::Snapshot, Uuid::new_v4(), Utc::now())
        .unwrap();
    let staging = session
        .generated_name(DatabaseSnapshotObjectKind::Staging, Uuid::new_v4(), Utc::now())
        .unwrap();
    let safety = session
        .generated_name(DatabaseSnapshotObjectKind::SafetyCopy, Uuid::new_v4(), Utc::now())
        .unwrap();
    source.close().await.unwrap();
    session
        .create(&snapshot, &metadata, &control, &SnapshotDispatch)
        .await
        .unwrap();

    let source = PgDriver.connect(source_options.clone()).await.unwrap();
    source
        .execute("UPDATE snapshot_rows SET value = 'after' WHERE id = 1")
        .await
        .unwrap();
    source.close().await.unwrap();
    for sql in [
        "ALTER DATABASE snapshot_source OWNER TO postgres",
        "REVOKE CONNECT ON DATABASE snapshot_source FROM snapshot_reader",
        "ALTER DATABASE snapshot_source SET statement_timeout = '33s'",
        "ALTER ROLE snapshot_reader IN DATABASE snapshot_source SET work_mem = '64MB'",
    ] {
        admin.execute(sql).await.unwrap();
    }
    let safety_metadata = session.capture_metadata(&control).await.unwrap();

    session
        .stage_restore(&snapshot, &staging, &metadata, &control, &SnapshotDispatch)
        .await
        .unwrap();
    session
        .verify_staged_restore(&staging, &metadata, &control)
        .await
        .unwrap();
    session
        .preserve_live_database("snapshot_source", &safety, &control, &SnapshotDispatch)
        .await
        .unwrap();
    session
        .promote_restore("snapshot_source", &staging, &control, &SnapshotDispatch)
        .await
        .unwrap();
    assert_eq!(session.capture_metadata(&control).await.unwrap(), metadata);
    session.close().await.unwrap();

    for (database, expected) in [("snapshot_source", "before"), (safety.as_str(), "after")] {
        let mut options = admin_options.clone();
        options.database = database.into();
        let connection = PgDriver.connect(options).await.unwrap();
        let result = connection
            .query("SELECT value FROM snapshot_rows WHERE id = 1")
            .await
            .unwrap();
        assert_eq!(result.rows, vec![vec![Value::Text(expected.into())]]);
        connection.close().await.unwrap();
    }
    let safety_options = ConnectOptions {
        host,
        port,
        database: safety,
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let safety_connection = PgDriver.connect(safety_options).await.unwrap();
    let mut safety_session = safety_connection
        .open_database_snapshot_session(&control)
        .await
        .unwrap();
    assert_eq!(
        safety_session.capture_metadata(&control).await.unwrap(),
        safety_metadata
    );
    safety_session.close().await.unwrap();
    safety_connection.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires docker"]
async fn staged_restore_refuses_missing_metadata_roles_before_creating_staging_or_replacing_live_data() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let admin_options = ConnectOptions {
        host: host.clone(),
        port,
        database: "postgres".into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let admin = PgDriver.connect(admin_options.clone()).await.unwrap();
    for sql in [
        "CREATE ROLE snapshot_owner LOGIN",
        "CREATE ROLE snapshot_reader LOGIN",
        "CREATE DATABASE snapshot_source OWNER snapshot_owner",
        "GRANT CONNECT ON DATABASE snapshot_source TO snapshot_reader WITH GRANT OPTION",
        "ALTER DATABASE snapshot_source SET statement_timeout = '17s'",
        "ALTER ROLE snapshot_reader IN DATABASE snapshot_source SET work_mem = '12MB'",
    ] {
        admin.execute(sql).await.unwrap();
    }
    let mut source_options = admin_options.clone();
    source_options.database = "snapshot_source".into();
    let source = PgDriver.connect(source_options.clone()).await.unwrap();
    source
        .execute("CREATE TABLE snapshot_rows (id integer PRIMARY KEY, value text NOT NULL)")
        .await
        .unwrap();
    source
        .execute("INSERT INTO snapshot_rows (id, value) VALUES (1, 'before')")
        .await
        .unwrap();
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    let mut session = source.open_database_snapshot_session(&control).await.unwrap();
    let metadata = session.capture_metadata(&control).await.unwrap();
    let snapshot = session
        .generated_name(DatabaseSnapshotObjectKind::Snapshot, Uuid::new_v4(), Utc::now())
        .unwrap();
    let staging = session
        .generated_name(DatabaseSnapshotObjectKind::Staging, Uuid::new_v4(), Utc::now())
        .unwrap();
    source.close().await.unwrap();
    session
        .create(&snapshot, &metadata, &control, &SnapshotDispatch)
        .await
        .unwrap();

    let source = PgDriver.connect(source_options.clone()).await.unwrap();
    source
        .execute("UPDATE snapshot_rows SET value = 'live' WHERE id = 1")
        .await
        .unwrap();
    source.close().await.unwrap();
    for database in ["snapshot_source", snapshot.as_str()] {
        admin
            .execute(&format!("REVOKE CONNECT ON DATABASE {database} FROM snapshot_reader"))
            .await
            .unwrap();
        admin
            .execute(&format!(
                "ALTER ROLE snapshot_reader IN DATABASE {database} RESET work_mem"
            ))
            .await
            .unwrap();
    }
    admin.execute("DROP ROLE snapshot_reader").await.unwrap();

    let error = session
        .stage_restore(&snapshot, &staging, &metadata, &control, &SnapshotDispatch)
        .await
        .expect_err("missing restore role");
    assert!(matches!(error, DriverError::PolicyDenied(message) if message.contains("role that no longer exists")));
    let staging_count = admin
        .query(&format!(
            "SELECT count(*)::bigint FROM pg_catalog.pg_database WHERE datname = '{staging}'"
        ))
        .await
        .unwrap();
    assert_eq!(staging_count.rows, vec![vec![Value::Int(0)]]);
    session.close().await.unwrap();

    let source = PgDriver.connect(source_options).await.unwrap();
    let live = source
        .query("SELECT value FROM snapshot_rows WHERE id = 1")
        .await
        .unwrap();
    assert_eq!(live.rows, vec![vec![Value::Text("live".into())]]);
    source.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_renamed_live_database_can_be_put_back_and_a_staging_copy_dropped() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let admin_options = ConnectOptions {
        host: host.clone(),
        port,
        database: "postgres".into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let admin = PgDriver.connect(admin_options.clone()).await.unwrap();
    admin.execute("CREATE DATABASE snapshot_source").await.unwrap();
    let mut source_options = admin_options.clone();
    source_options.database = "snapshot_source".into();
    let source = PgDriver.connect(source_options).await.unwrap();
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    let mut session = source.open_database_snapshot_session(&control).await.unwrap();
    let id = Uuid::new_v4();
    let safety_copy = session
        .generated_name(DatabaseSnapshotObjectKind::SafetyCopy, id, Utc::now())
        .unwrap();
    let staging = session
        .generated_name(DatabaseSnapshotObjectKind::Staging, id, Utc::now())
        .unwrap();
    source.close().await.unwrap();
    admin.execute(&format!("CREATE DATABASE \"{staging}\"")).await.unwrap();
    session
        .preserve_live_database("snapshot_source", &safety_copy, &control, &SnapshotDispatch)
        .await
        .unwrap();
    assert!(!session.object_exists("snapshot_source", &control).await.unwrap());

    session
        .undo_live_rename("snapshot_source", &safety_copy, &control)
        .await
        .unwrap();
    session.discard(&staging, &control).await.unwrap();

    assert!(session.object_exists("snapshot_source", &control).await.unwrap());
    assert!(!session.object_exists(&safety_copy, &control).await.unwrap());
    assert!(!session.object_exists(&staging, &control).await.unwrap());
    assert!(session.object_exists("postgres", &control).await.is_err());
    session.close().await.unwrap();
}
