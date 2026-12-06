use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bookie_core::{
    DatabaseSnapshotDispatch, DatabaseSnapshotObjectKind, DatabaseSnapshotSession, DriverError, OperationControl, Value,
};
use chrono::Utc;
use uuid::Uuid;

use super::{connect, start_mssql};

fn control() -> OperationControl {
    OperationControl::with_timeout(Duration::from_secs(30))
}

fn quote_identifier(value: &str) -> String {
    format!("[{}]", value.replace(']', "]]"))
}

fn quote_string(value: &str) -> String {
    format!("N'{}'", value.replace('\'', "''"))
}

async fn create_unmanaged_snapshot(source: &dyn bookie_core::Connection, database: &str, name: &str) {
    let files = source
        .query("SELECT name, physical_name FROM sys.database_files WHERE type = 0 AND state = 0")
        .await
        .expect("read source data files");
    let mut statement = format!("CREATE DATABASE {} ON ", quote_identifier(name));
    for (index, row) in files.rows.iter().enumerate() {
        let Some(Value::Text(logical_name)) = row.first() else {
            panic!("source data file has no logical name");
        };
        let Some(Value::Text(physical_name)) = row.get(1) else {
            panic!("source data file has no physical path");
        };
        if index > 0 {
            statement.push_str(", ");
        }
        statement.push_str(&format!(
            "(NAME = {}, FILENAME = {})",
            quote_identifier(logical_name),
            quote_string(&format!("{physical_name}.{name}.ss"))
        ));
    }
    statement.push_str(&format!(" AS SNAPSHOT OF {}", quote_identifier(database)));
    source
        .execute(&statement)
        .await
        .expect("create unmanaged SQL Server snapshot");
}

#[derive(Default)]
struct TestDispatch(AtomicBool);

#[async_trait]
impl DatabaseSnapshotDispatch for TestDispatch {
    async fn mark_dispatched(&self) -> Result<(), DriverError> {
        self.0.store(true, Ordering::Release);
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn mssql_managed_snapshots_refuse_multiple_revert_targets_and_restore_native_state() {
    let (_container, mut options) = start_mssql().await;
    let admin = connect(options.clone()).await;
    let database = format!("bookie_snapshot_{}", Uuid::new_v4().simple());
    let login = format!("bookie_owner_{}", Uuid::new_v4().simple());
    admin
        .execute(&format!("CREATE DATABASE [{database}]"))
        .await
        .expect("create source database");
    admin
        .execute(&format!("CREATE LOGIN [{login}] WITH PASSWORD = 'BookieSnapshot!42'"))
        .await
        .expect("create metadata test login");
    admin.close().await.expect("close master connection");

    options.database.clone_from(&database);
    let source = connect(options.clone()).await;
    source
        .execute(
            "CREATE TABLE dbo.snapshot_probe (id int NOT NULL PRIMARY KEY, marker nvarchar(32) NOT NULL);
             INSERT INTO dbo.snapshot_probe (id, marker) VALUES (1, N'before');",
        )
        .await
        .expect("seed the source database");
    source
        .execute(&format!(
            "CREATE USER [{login}] FOR LOGIN [{login}];
             GRANT SELECT ON dbo.snapshot_probe TO [{login}];
             GRANT CREATE TABLE TO [{login}];
             ALTER AUTHORIZATION ON DATABASE::[{database}] TO [{login}];
             ALTER DATABASE [{database}] SET RECOVERY FULL;"
        ))
        .await
        .expect("set database metadata before snapshot");
    let unmanaged = format!("external_snapshot_{}", Uuid::new_v4().simple());
    create_unmanaged_snapshot(source.as_ref(), &database, &unmanaged).await;
    let mut session = source
        .open_database_snapshot_session(&control())
        .await
        .expect("open native snapshot session");
    assert_eq!(
        session.restore_mode(),
        bookie_core::DatabaseSnapshotRestoreMode::NativeDestructive
    );
    source.close().await.expect("close source connection before restore");

    let metadata = session
        .capture_metadata(&control())
        .await
        .expect("capture source snapshot metadata");
    let first = session
        .generated_name(DatabaseSnapshotObjectKind::Snapshot, Uuid::new_v4(), Utc::now())
        .expect("first snapshot name");
    let unmanaged_preflight = session
        .preflight(&control())
        .await
        .expect("preflight with unmanaged snapshot");
    assert!(!unmanaged_preflight.can_create);
    assert!(!unmanaged_preflight.can_restore);
    let unmanaged_dispatch = TestDispatch::default();
    let error = session
        .create(&first, &metadata, &control(), &unmanaged_dispatch)
        .await
        .expect_err("BookiE must not create beside an unmanaged snapshot");
    assert!(matches!(error, DriverError::PolicyDenied(_)));
    assert!(!unmanaged_dispatch.0.load(Ordering::Acquire));
    let admin = connect(ConnectOptions {
        database: "master".into(),
        ..options.clone()
    })
    .await;
    admin
        .execute(&format!("DROP DATABASE {}", quote_identifier(&unmanaged)))
        .await
        .expect("remove unmanaged snapshot explicitly");
    admin.close().await.expect("close external snapshot cleanup connection");
    session
        .create(&first, &metadata, &control(), &TestDispatch::default())
        .await
        .expect("create first native snapshot");
    let second = session
        .generated_name(DatabaseSnapshotObjectKind::Snapshot, Uuid::new_v4(), Utc::now())
        .expect("second snapshot name");
    session
        .create(&second, &metadata, &control(), &TestDispatch::default())
        .await
        .expect("create second native snapshot");

    let preflight = session
        .preflight(&control())
        .await
        .expect("preflight with two snapshots");
    assert!(
        !preflight.can_restore,
        "SQL Server cannot revert while another snapshot exists"
    );
    let not_dispatched = TestDispatch::default();
    let error = session
        .restore_native(&first, &control(), &not_dispatched)
        .await
        .expect_err("revert must refuse when a second snapshot exists");
    assert!(matches!(error, DriverError::PolicyDenied(_)));
    assert!(!not_dispatched.0.load(Ordering::Acquire));

    session
        .delete(&second, &control(), &TestDispatch::default())
        .await
        .expect("delete the extra snapshot explicitly");
    let changed = connect(options.clone()).await;
    changed
        .execute(&format!(
            "UPDATE dbo.snapshot_probe SET marker = N'after' WHERE id = 1;
             REVOKE SELECT ON dbo.snapshot_probe FROM [{login}];
             REVOKE CREATE TABLE FROM [{login}];
             ALTER AUTHORIZATION ON DATABASE::[{database}] TO [sa];
             ALTER DATABASE [{database}] SET RECOVERY SIMPLE;"
        ))
        .await
        .expect("change data and metadata after snapshot");
    let revoked = changed
        .query(&format!(
            "SELECT COUNT_BIG(*) FROM sys.database_permissions dp \
             JOIN sys.database_principals p ON p.principal_id = dp.grantee_principal_id \
             WHERE p.name = N'{login}' AND dp.state_desc = N'GRANT' AND \
             ((dp.class = 0 AND dp.permission_name = N'CREATE TABLE') OR \
              (dp.class = 1 AND dp.major_id = OBJECT_ID(N'dbo.snapshot_probe') AND dp.permission_name = N'SELECT'))"
        ))
        .await
        .expect("verify the grant was changed after snapshot");
    assert!(matches!(revoked.rows[0].first(), Some(Value::Int(0))));
    changed.close().await.expect("close changed source connection");

    let preflight = session
        .preflight(&control())
        .await
        .expect("preflight with one snapshot and no source sessions");
    assert!(
        preflight.can_restore,
        "the selected snapshot is the only one for the source"
    );
    let dispatched = TestDispatch::default();
    session
        .restore_native(&first, &control(), &dispatched)
        .await
        .expect("revert the source database to the native snapshot");
    assert!(dispatched.0.load(Ordering::Acquire));

    let restored = connect(options.clone()).await;
    let result = restored
        .query("SELECT marker FROM dbo.snapshot_probe WHERE id = 1")
        .await
        .expect("read restored source database");
    assert!(matches!(result.rows[0].first(), Some(Value::Text(marker)) if marker == "before"));
    let grant = restored
        .query(&format!(
            "SELECT COUNT_BIG(*) FROM sys.database_permissions dp \
             JOIN sys.database_principals p ON p.principal_id = dp.grantee_principal_id \
             WHERE p.name = N'{login}' AND dp.state_desc = N'GRANT' AND \
             ((dp.class = 0 AND dp.permission_name = N'CREATE TABLE') OR \
              (dp.class = 1 AND dp.major_id = OBJECT_ID(N'dbo.snapshot_probe') AND dp.permission_name = N'SELECT'))"
        ))
        .await
        .expect("read restored database grant");
    assert!(matches!(grant.rows[0].first(), Some(Value::Int(2))));
    restored.close().await.expect("close restored source connection");

    let admin = connect(ConnectOptions {
        database: "master".into(),
        ..options.clone()
    })
    .await;
    let metadata = admin
        .query(&format!(
            "SELECT SUSER_SNAME(owner_sid), recovery_model_desc FROM sys.databases WHERE name = N'{database}'"
        ))
        .await
        .expect("read restored owner and database configuration");
    assert!(matches!(metadata.rows[0].first(), Some(Value::Text(owner)) if owner == &login));
    assert!(matches!(metadata.rows[0].get(1), Some(Value::Text(model)) if model == "FULL"));
    admin.close().await.expect("close metadata connection");

    if session
        .object_exists(&first, &control())
        .await
        .expect("check reverted snapshot")
    {
        session
            .delete(&first, &control(), &TestDispatch::default())
            .await
            .expect("delete native snapshot");
    }
    session.close().await.expect("close snapshot session");
    options.database = "master".into();
    let admin = connect(options).await;
    admin
        .execute(&format!("DROP DATABASE [{database}]"))
        .await
        .expect("drop source database");
    admin
        .execute(&format!("DROP LOGIN [{login}]"))
        .await
        .expect("drop metadata test login");
    admin.close().await.expect("close master connection");
}
