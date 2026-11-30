#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use bookie_app_services::command_bridge::{ChannelEventSink, Command, DispatchContext, Epoch, Event, dispatch};
use bookie_app_services::database_service::DatabaseService;
use bookie_app_services::driver_error_presentation::DriverFailurePresentation;
use bookie_app_services::read_session::{ReadSession, SessionAccess};
use bookie_app_services::read_session_store::{ReadSessionStore, SessionId};
use bookie_core::{
    AuthMode, ConnectOptions, DatabaseDriver, DriverRegistry, Environment, OperationControl, TableInfo, Value,
};
use bookie_storage::SavedConnection;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn saved(path: &std::path::Path, id: Uuid) -> SavedConnection {
    SavedConnection {
        auth_source: None,
        id,
        name: "session".into(),
        driver_id: "sqlite".into(),
        host: String::new(),
        port: 0,
        socket_dir: None,
        socket_path: None,
        database: path.to_string_lossy().into_owned(),
        username: String::new(),
        use_tls: false,
        tls_mode: None,
        tls_root_cert: None,
        tls_client_cert: None,
        tls_client_key: None,
        read_only: true,
        auth_mode: AuthMode::Password,
        environment: Environment::Dev,
        ssh: None,
        last_opened_at: None,
        connect_timeout_secs: None,
        query_timeout_secs: None,
        attached_databases: Vec::new(),
        tls_strict_encryption: false,
    }
}

async fn seeded(path: &std::path::Path) {
    std::fs::File::create(path).unwrap();
    let writer = drivers_sqlite::SqliteDriver
        .connect(ConnectOptions {
            database: path.to_string_lossy().into_owned(),
            ..ConnectOptions::default()
        })
        .await
        .unwrap();
    writer
        .execute("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)")
        .await
        .unwrap();
    writer
        .execute("INSERT INTO items VALUES (1, 'a'), (2, 'b'), (3, NULL)")
        .await
        .unwrap();
    writer.close().await.unwrap();
}

async fn session(path: &std::path::Path, id: Uuid, database: Arc<DatabaseService>) -> ReadSession {
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(drivers_sqlite::SqliteDriver));
    ReadSession::open(
        saved(path, id),
        Arc::new(registry),
        database,
        CancellationToken::new(),
        SessionAccess::ReadOnly,
    )
    .await
    .expect("open")
}

async fn stored_session(path: &std::path::Path) -> (ReadSessionStore, SessionId) {
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(drivers_sqlite::SqliteDriver));
    let sessions = ReadSessionStore::new(Arc::new(registry), Arc::new(DatabaseService::new_isolated()));
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let opened = sessions.open_file(path, &control).await.unwrap();
    (sessions, opened.session_id)
}

#[tokio::test]
async fn a_session_lists_tables_and_reads_typed_pages() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let id = Uuid::new_v4();
    let database = Arc::new(DatabaseService::new_isolated());
    let session = session(&path, id, database.clone()).await;

    let items = session
        .tables
        .iter()
        .find(|table| table.name == "items")
        .expect("items table")
        .clone();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    assert!(session.open_table_cursor(&items, &control).await.unwrap().is_none());
    let first = session.read_page(&items, 0, 2, &control).await.expect("first page");
    let last = session.read_page(&items, 2, 2, &control).await.expect("last page");
    assert_eq!(first.rows.len(), 2);
    assert_eq!(last.rows.len(), 1);
    assert_eq!(last.rows.iter().next().map(|row| row[1].clone()), Some(Value::Null));
}

#[tokio::test]
async fn page_sizes_are_bounded_before_a_read() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let session = session(&path, Uuid::new_v4(), Arc::new(DatabaseService::new_isolated())).await;
    let table = session.tables.iter().find(|table| table.name == "items").unwrap();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let maximum = bookie_core::MAX_QUERY_CURSOR_PAGE_ROWS as u64;

    assert_eq!(
        session.read_page(table, 0, maximum, &control).await.unwrap().rows.len(),
        3
    );
    for limit in [0, maximum + 1, u64::MAX] {
        assert!(matches!(
            session.read_page(table, 0, limit, &control).await,
            Err(DriverFailurePresentation::Unsupported(_))
        ));
    }
}

#[tokio::test]
async fn a_cancelled_page_read_returns_cancelled() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let id = Uuid::new_v4();
    let database = Arc::new(DatabaseService::new_isolated());
    let session = session(&path, id, database).await;
    let items = session
        .tables
        .iter()
        .find(|table| table.name == "items")
        .expect("items table");
    let cancellation = tokio_util::sync::CancellationToken::new();
    cancellation.cancel();
    let control = OperationControl::new(cancellation, None);

    assert!(matches!(
        session.read_page(items, 0, 2, &control).await,
        Err(DriverFailurePresentation::Cancelled)
    ));
}

#[tokio::test]
async fn dropping_a_session_removes_its_connection() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let id = Uuid::new_v4();
    let database = Arc::new(DatabaseService::new_isolated());
    let session = session(&path, id, database.clone()).await;
    assert!(database.is_active(id));

    drop(session);

    assert!(!database.is_active(id));
}

#[tokio::test]
async fn an_old_session_cannot_read_or_close_a_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let id = Uuid::new_v4();
    let database = Arc::new(DatabaseService::new_isolated());
    let old = session(&path, id, database.clone()).await;
    let table = old.tables.iter().find(|table| table.name == "items").unwrap().clone();
    database.close(id);
    let replacement = session(&path, id, database.clone()).await;
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    assert!(matches!(
        old.read_page(&table, 0, 2, &control).await,
        Err(DriverFailurePresentation::Disconnected)
    ));
    assert!(matches!(
        old.run_query("SELECT 1", &control).await,
        Err(DriverFailurePresentation::Disconnected)
    ));
    let registry = DriverRegistry::new();
    assert!(matches!(
        old.with_subscription::<(), _, _>(&registry, &control, |_| async { panic!("stale callback") })
            .await,
        Err(DriverFailurePresentation::Disconnected)
    ));
    drop(old);
    assert_eq!(
        replacement.read_page(&table, 0, 2, &control).await.unwrap().rows.len(),
        2
    );
}

#[tokio::test]
async fn a_writable_saved_configuration_cannot_write_through_a_read_session() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let mut configuration = saved(&path, Uuid::new_v4());
    configuration.read_only = false;
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(drivers_sqlite::SqliteDriver));
    let session = ReadSession::open(
        configuration,
        Arc::new(registry),
        Arc::new(DatabaseService::new_isolated()),
        CancellationToken::new(),
        SessionAccess::ReadOnly,
    )
    .await
    .unwrap();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    for sql in [
        "INSERT INTO items VALUES (4, 'x')",
        "UPDATE items SET name = 'x'",
        "DELETE FROM items",
        "CREATE TABLE extra (id INTEGER)",
    ] {
        assert!(session.run_query(sql, &control).await.is_err(), "write accepted: {sql}");
    }
    let result = session.run_query("SELECT count(*) FROM items", &control).await.unwrap();
    assert_eq!(result.rows.iter().next().map(|row| row[0].clone()), Some(Value::Int(3)));
}

#[tokio::test]
async fn a_missing_table_is_a_typed_query_failure() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let id = Uuid::new_v4();
    let session = session(&path, id, Arc::new(DatabaseService::new_isolated())).await;

    let missing = TableInfo {
        schema: None,
        name: "nope".into(),
    };
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let failure = session.read_page(&missing, 0, 10, &control).await.unwrap_err();
    assert!(
        matches!(failure, DriverFailurePresentation::Query { .. }),
        "{failure:?}"
    );
}

#[tokio::test]
async fn sql_runs_through_the_guard_and_a_write_is_refused_on_a_read_only_session() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let session = session(&path, Uuid::new_v4(), Arc::new(DatabaseService::new_isolated())).await;
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    let result = session
        .run_query("SELECT id, name FROM items WHERE id >= 2 ORDER BY id", &control)
        .await
        .expect("select");
    assert_eq!(result.rows.len(), 2);
    assert_eq!(result.rows.iter().nth(1).map(|row| row[1].clone()), Some(Value::Null));

    let refused = session.run_query("DELETE FROM items", &control).await.unwrap_err();
    assert!(
        matches!(
            refused,
            DriverFailurePresentation::ReadOnly | DriverFailurePresentation::PolicyDenied(_)
        ),
        "{refused:?}"
    );
    let still = session
        .run_query("SELECT count(*) FROM items", &control)
        .await
        .expect("count");
    assert_eq!(still.rows.iter().next().map(|row| row[0].clone()), Some(Value::Int(3)));
}

#[tokio::test]
async fn a_read_command_returns_its_epoch_and_guarded_query_result() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let (sessions, session_id) = stored_session(&path).await;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::RunQuery {
            epoch: Epoch(42),
            session_id,
            sql: "SELECT id FROM items ORDER BY id".into(),
            params: Vec::new(),
            max_rows: 2,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::QueryCompleted { epoch, outcome } = receiver.try_recv().unwrap() else {
        panic!("query command returned a different event");
    };
    assert_eq!(epoch, Epoch(42));
    let result = outcome.unwrap().into_first();
    assert_eq!(result.rows.len(), 2);
    assert!(result.truncated);
    assert_eq!(result.rows.iter().next().unwrap()[0], Value::Int(1));
    assert_eq!(result.rows.iter().nth(1).unwrap()[0], Value::Int(2));
}

#[tokio::test]
async fn opening_a_file_returns_an_opaque_session_and_closing_it_retires_reads() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(drivers_sqlite::SqliteDriver));
    let database = Arc::new(DatabaseService::new_isolated());
    let sessions = ReadSessionStore::new(Arc::new(registry), database.clone());
    let (sender, mut receiver) = tokio::sync::mpsc::channel(4);
    let sink = ChannelEventSink::new(sender);
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::OpenConnectionFile {
            epoch: Epoch(70),
            path: path.clone(),
        },
        &control,
        &sink,
    )
    .await
    .unwrap();
    let Event::SessionOpened { epoch, outcome } = receiver.try_recv().unwrap() else {
        panic!("open command returned a different event");
    };
    assert_eq!(epoch, Epoch(70));
    let opened = outcome.unwrap();
    assert_eq!(opened.label, "session.db");
    assert_eq!(opened.driver_id, "sqlite");
    assert_eq!(
        opened
            .tables
            .iter()
            .map(|table| table.name.as_str())
            .collect::<Vec<_>>(),
        ["items"]
    );

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::RunQuery {
            epoch: Epoch(71),
            session_id: opened.session_id,
            sql: "SELECT count(*) FROM items".into(),
            params: Vec::new(),
            max_rows: bookie_core::MAX_QUERY_ROWS,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();
    let Event::QueryCompleted { outcome, .. } = receiver.try_recv().unwrap() else {
        panic!("query command returned a different event");
    };
    assert_eq!(
        outcome.unwrap().into_first().rows.iter().next().unwrap()[0],
        Value::Int(3)
    );

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::CloseSession {
            epoch: Epoch(72),
            session_id: opened.session_id,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        Event::SessionClosed {
            epoch: Epoch(72),
            closed: true
        }
    ));
    assert!(database.connection_overview().is_empty());
    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::RunQuery {
            epoch: Epoch(73),
            session_id: opened.session_id,
            sql: "SELECT 1".into(),
            params: Vec::new(),
            max_rows: bookie_core::MAX_QUERY_ROWS,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();
    assert!(matches!(
        receiver.try_recv().unwrap(),
        Event::QueryCompleted {
            outcome: Err(DriverFailurePresentation::Disconnected),
            ..
        }
    ));
}

#[tokio::test]
async fn an_open_session_is_released_when_its_event_cannot_be_delivered() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(drivers_sqlite::SqliteDriver));
    let database = Arc::new(DatabaseService::new_isolated());
    let sessions = ReadSessionStore::new(Arc::new(registry), database.clone());
    let (sender, _receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender.clone());
    sender
        .try_send(Event::SessionClosed {
            epoch: Epoch(0),
            closed: false,
        })
        .unwrap();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    let result = dispatch(
        DispatchContext::Sessions(&sessions),
        Command::OpenConnectionFile { epoch: Epoch(74), path },
        &control,
        &sink,
    )
    .await;

    assert_eq!(
        result,
        Err(bookie_app_services::command_bridge::DispatchError::EventSink(
            bookie_app_services::command_bridge::EventSinkError::Full
        ))
    );
    assert!(database.connection_overview().is_empty());
}

#[tokio::test]
async fn a_page_command_returns_the_requested_rows_with_its_epoch() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let (sessions, session_id) = stored_session(&path).await;
    let table = TableInfo {
        schema: None,
        name: "items".into(),
    };
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::ReadPage {
            epoch: Epoch(44),
            session_id,
            table,
            offset: 1,
            limit: 1,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::PageRead { epoch, outcome } = receiver.try_recv().unwrap() else {
        panic!("page command returned a different event");
    };
    assert_eq!(epoch, Epoch(44));
    assert_eq!(outcome.unwrap().rows.iter().next().unwrap()[0], Value::Int(2));
}

#[tokio::test]
async fn a_columns_command_lists_the_table_fields_with_its_epoch() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let (sessions, session_id) = stored_session(&path).await;
    let table = TableInfo {
        schema: None,
        name: "items".into(),
    };
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::ReadColumns {
            epoch: Epoch(46),
            session_id,
            table,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::ColumnsRead { epoch, outcome } = receiver.try_recv().unwrap() else {
        panic!("columns command returned a different event");
    };
    assert_eq!(epoch, Epoch(46));
    assert!(!outcome.unwrap().is_empty());
}

#[tokio::test]
async fn a_structure_command_lists_the_tables_own_indexes_with_its_epoch() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let writer = drivers_sqlite::SqliteDriver
        .connect(ConnectOptions {
            database: path.to_string_lossy().into_owned(),
            ..ConnectOptions::default()
        })
        .await
        .unwrap();
    writer.execute("CREATE INDEX by_name ON items (name)").await.unwrap();
    drop(writer);
    let (sessions, session_id) = stored_session(&path).await;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::ReadStructure {
            epoch: Epoch(52),
            session_id,
            table: TableInfo {
                schema: None,
                name: "items".into(),
            },
            capabilities: bookie_core::DatabaseDriver::capabilities(&drivers_sqlite::SqliteDriver),
        },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::StructureRead { epoch, outcome } = receiver.try_recv().unwrap() else {
        panic!("structure command returned a different event");
    };
    assert_eq!(epoch, Epoch(52));
    let structure = outcome.unwrap();
    assert!(
        structure
            .indexes
            .iter()
            .any(|index| index.name == "by_name" && index.columns == ["name"]),
        "{:?}",
        structure.indexes
    );
}

#[tokio::test]
async fn a_catalog_command_answers_with_its_epoch_for_a_supported_kind() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let (sessions, session_id) = stored_session(&path).await;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::ReadCatalog {
            epoch: Epoch(47),
            session_id,
            kind: bookie_core::CatalogObjectKind::Trigger,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::CatalogRead { epoch, .. } = receiver.try_recv().unwrap() else {
        panic!("catalog command returned a different event");
    };
    assert_eq!(epoch, Epoch(47));
}

#[tokio::test]
async fn a_data_dictionary_command_describes_the_tables_with_its_epoch() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let (sessions, session_id) = stored_session(&path).await;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let capabilities = bookie_core::DatabaseDriver::capabilities(&drivers_sqlite::SqliteDriver);

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::ReadDataDictionary {
            epoch: Epoch(48),
            session_id,
            capabilities,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::DataDictionaryRead { epoch, outcome } = receiver.try_recv().unwrap() else {
        panic!("data dictionary command returned a different event");
    };
    assert_eq!(epoch, Epoch(48));
    let result = outcome.unwrap();
    assert!(
        result
            .rows
            .iter()
            .any(|row| row.iter().any(|value| *value == Value::Text("items".into())))
    );
}

#[tokio::test]
async fn a_status_command_returns_the_active_connection_with_its_epoch() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let (sessions, session_id) = stored_session(&path).await;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::ReadConnectionStatus {
            epoch: Epoch(45),
            session_id,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::ConnectionStatusRead { epoch, outcome } = receiver.try_recv().unwrap() else {
        panic!("status command returned a different event");
    };
    assert_eq!(epoch, Epoch(45));
    assert_eq!(outcome.len(), 1);
    assert_eq!(outcome[0].name, "session.db");
    assert_eq!(outcome[0].driver_id, "sqlite");
}

#[tokio::test]
async fn a_cancelled_saved_connection_list_emits_its_epoch_without_loading_storage() {
    let cancellation = tokio_util::sync::CancellationToken::new();
    cancellation.cancel();
    let control = OperationControl::new(cancellation, None);
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);

    dispatch(
        DispatchContext::SavedConnections,
        Command::ListSavedConnections { epoch: Epoch(47) },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::SavedConnectionsListed { epoch, outcome } = receiver.try_recv().unwrap() else {
        panic!("saved-connection command returned a different event");
    };
    assert_eq!(epoch, Epoch(47));
    assert!(outcome.is_err());
}

#[tokio::test]
async fn a_denied_write_command_does_not_change_the_database() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session.db");
    seeded(&path).await;
    let (sessions, session_id) = stored_session(&path).await;
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));

    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::RunQuery {
            epoch: Epoch(43),
            session_id,
            sql: "DELETE FROM items".into(),
            params: Vec::new(),
            max_rows: bookie_core::MAX_QUERY_ROWS,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();

    let Event::QueryCompleted { outcome, .. } = receiver.try_recv().unwrap() else {
        panic!("query command returned a different event");
    };
    assert!(matches!(
        outcome,
        Err(DriverFailurePresentation::ReadOnly | DriverFailurePresentation::PolicyDenied(_))
    ));
    dispatch(
        DispatchContext::Sessions(&sessions),
        Command::RunQuery {
            epoch: Epoch(46),
            session_id,
            sql: "SELECT count(*) FROM items".into(),
            params: Vec::new(),
            max_rows: bookie_core::MAX_QUERY_ROWS,
        },
        &control,
        &sink,
    )
    .await
    .unwrap();
    let Event::QueryCompleted { outcome, .. } = receiver.try_recv().unwrap() else {
        panic!("query command returned a different event");
    };
    assert_eq!(
        outcome.unwrap().into_first().rows.iter().next().unwrap()[0],
        Value::Int(3)
    );
}
