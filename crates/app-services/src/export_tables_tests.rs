use std::sync::Arc;

use bookie_core::export::{CsvOptions, ResultFormat};
use bookie_core::{ConnectOptions, Connection, DatabaseDriver};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::export_pages::PageRunner;

struct Fixture {
    runtime: Arc<tokio::runtime::Runtime>,
    conn: Arc<dyn Connection>,
    run: PageRunner,
    _database: tempfile::TempDir,
}

fn fixture(tables: &[(&str, usize)]) -> Fixture {
    let database = tempfile::tempdir().unwrap();
    let runtime = Arc::new(tokio::runtime::Runtime::new().unwrap());
    let path = database.path().join("source.sqlite");
    std::fs::File::create(&path).unwrap();
    let conn: Arc<dyn Connection> = runtime.block_on(async {
        let conn = drivers_sqlite::SqliteDriver
            .connect(ConnectOptions {
                database: path.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        for (name, rows) in tables {
            conn.execute(&format!("CREATE TABLE \"{name}\" (id INTEGER PRIMARY KEY, label TEXT)"))
                .await
                .unwrap();
            for id in 1..=*rows {
                conn.execute(&format!("INSERT INTO \"{name}\" VALUES ({id}, 'row {id}')"))
                    .await
                    .unwrap();
            }
        }
        Arc::from(conn)
    });
    let handle = runtime.clone();
    let run: PageRunner = Arc::new(move |future| handle.block_on(future));
    Fixture {
        runtime,
        conn,
        run,
        _database: database,
    }
}

fn targets(fixture: &Fixture, names: &[&str]) -> Vec<TableTarget> {
    names
        .iter()
        .map(|name| TableTarget {
            schema: None,
            table: (*name).to_string(),
            columns: fixture
                .runtime
                .block_on(fixture.conn.fetch_columns(None, name))
                .unwrap_or_default(),
        })
        .collect()
}

fn request<'a>(
    tables: &'a [TableTarget],
    directory: &'a Path,
    csv: &'a CsvOptions,
    max_rows: usize,
) -> TableExportRequest<'a> {
    TableExportRequest {
        driver_id: "sqlite",
        tables,
        directory,
        format: ResultFormat::Csv,
        extension: "csv",
        csv,
        max_rows_per_table: Some(max_rows),
        timeout_secs: 30,
    }
}

#[tokio::test]
async fn the_blocking_writer_gets_pages_and_errors_from_the_async_runtime() {
    let async_thread = std::thread::current().id();
    export_with_async_pages(move |run| {
        assert_ne!(std::thread::current().id(), async_thread);
        let rows = run(Box::pin(async move {
            tokio::task::yield_now().await;
            assert_eq!(std::thread::current().id(), async_thread);
            Ok(vec![vec![bookie_core::Value::Int(42)]])
        }))
        .unwrap();
        assert_eq!(rows, vec![vec![bookie_core::Value::Int(42)]]);
        assert!(matches!(
            run(Box::pin(async { Err(ExportError::Cancelled) })),
            Err(ExportError::Cancelled)
        ));
        Ok(Vec::new())
    })
    .await
    .unwrap();
}

#[test]
fn long_unicode_names_produce_usable_distinct_export_paths() {
    let directory = tempfile::tempdir().unwrap();
    let mut used = HashSet::new();
    let name = "𐐀".repeat(120);
    for _ in 0..2 {
        let stem = file_stem(&name, &mut used);
        let path = directory.path().join(format!("{stem}.csv"));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap();
    }
}

#[test]
fn export_filename_collisions_keep_distinct_files_and_refuse_overwrite() {
    let volume = std::env::var_os("BOOKIE_TEST_EXPORT_VOLUME");
    let directory = if let Some(volume) = &volume {
        let directory = tempfile::tempdir_in(volume).unwrap();
        let lower = directory.path().join("probe");
        std::fs::write(&lower, "").unwrap();
        assert!(
            directory.path().join("PROBE").exists(),
            "expected case-insensitive lookup"
        );
        std::fs::remove_file(lower).unwrap();
        let composed = directory.path().join("caf\u{e9}");
        std::fs::write(&composed, "").unwrap();
        assert!(
            directory.path().join("cafe\u{301}").exists(),
            "expected normalization-insensitive lookup"
        );
        std::fs::remove_file(composed).unwrap();
        directory
    } else {
        tempfile::tempdir().unwrap()
    };
    let names = ["가", "가", "Orders", "orders"];
    let mut used = HashSet::new();
    let paths = names.map(|name| directory.path().join(format!("{}.csv", file_stem(name, &mut used))));
    let csv = CsvOptions::default();
    let export = ResultExport {
        format: ResultFormat::Csv,
        csv: &csv,
        sql: None,
    };
    let database = fixture(&[(names[0], 1), (names[1], 2)]);
    let write = |path: &Path, result: bookie_core::QueryResult| {
        let mut rows = Some(result.rows.into_rows());
        write_paged_file_no_replace(path, &result.columns, 0, &export, || Ok(rows.take()), || false, |_| {})
    };
    for (index, path) in paths.iter().enumerate() {
        let sql = match index {
            0 | 1 => format!("SELECT id, label FROM \"{}\" ORDER BY id", names[index]),
            _ => format!("SELECT {index} AS id, 'case test' AS label"),
        };
        let result = database.runtime.block_on(database.conn.query(&sql)).unwrap();
        write(path, result).unwrap();
    }
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), paths.len());
    for (path, expected) in paths.iter().zip(["1,row 1", "2,row 2", "2,case test", "3,case test"]) {
        assert!(
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .any(|line| line == expected)
        );
    }
    let existing = std::fs::read(&paths[0]).unwrap();
    let replacement = database.runtime.block_on(database.conn.query("SELECT 999")).unwrap();
    assert!(write(&paths[0], replacement).is_err());
    assert_eq!(std::fs::read(&paths[0]).unwrap(), existing);
    if volume.is_some() {
        for (alias, original) in [("가.csv", &paths[0]), ("ORDERS.csv", &paths[2])] {
            let alias = directory.path().join(alias);
            let existing = std::fs::read(original).unwrap();
            assert_eq!(std::fs::read(&alias).unwrap(), existing);
            let replacement = database.runtime.block_on(database.conn.query("SELECT 999")).unwrap();
            assert!(write(&alias, replacement).is_err());
            assert_eq!(std::fs::read(original).unwrap(), existing);
        }
    }
}

#[test]
fn file_names_are_safe_and_unique() {
    let mut used = HashSet::new();
    assert_eq!(file_stem("public.orders", &mut used), "public.orders");
    assert_eq!(file_stem("Public.Orders", &mut used), "Public.Orders-2");
    assert_eq!(file_stem("../etc/passwd", &mut used), "_.._etc_passwd");
    assert_eq!(file_stem("a b/c:d", &mut used), "a_b_c_d");
    assert_eq!(file_stem(&"x".repeat(300), &mut used).len(), MAX_FILE_STEM_BYTES);

    let mut normalization_collisions = HashSet::new();
    assert_eq!(file_stem("가", &mut normalization_collisions), "가");
    assert_eq!(file_stem("가", &mut normalization_collisions), "가-2");
}

#[test]
fn names_that_differ_only_by_normalization_get_different_files() {
    let mut used = HashSet::new();
    let composed = file_stem("caf\u{e9}", &mut used);
    let decomposed = file_stem("cafe\u{301}", &mut used);
    assert_ne!(composed, decomposed);
    assert!(
        !decomposed.ends_with("-2"),
        "a distinct name is not a numbered duplicate"
    );
}

#[test]
fn a_request_with_a_zero_cap_no_table_or_no_folder_is_refused_before_anything_runs() {
    let fixture = fixture(&[("t", 1)]);
    let tables = targets(&fixture, &["t"]);
    let directory = tempfile::tempdir().unwrap();
    let csv = CsvOptions::default();
    let run = |request: TableExportRequest<'_>| {
        export_tables(
            test_guard(fixture.conn.clone()),
            &drivers_sqlite::SqliteDriver,
            &request,
            &fixture.run,
            &CancellationToken::new(),
            |_, _| {},
        )
    };
    assert!(
        run(request(&tables, directory.path(), &csv, 0))
            .unwrap_err()
            .contains("row limit")
    );
    assert!(
        run(request(&[], directory.path(), &csv, 5))
            .unwrap_err()
            .contains("at least one table")
    );
    let too_many = vec![tables[0].clone(); MAX_TABLES_PER_EXPORT + 1];
    assert!(
        run(request(&too_many, directory.path(), &csv, 5))
            .unwrap_err()
            .contains("256")
    );
    let missing = directory.path().join("nope");
    assert!(run(request(&tables, &missing, &csv, 5)).unwrap_err().contains("folder"));
    let mut invalid = request(&tables, directory.path(), &csv, 5);
    invalid.extension = "../escaped";
    assert!(run(invalid).unwrap_err().contains("extension"));
}

#[test]
fn a_driver_without_snapshot_support_does_not_publish_any_files() {
    let fixture = fixture(&[("items", 3)]);
    let tables = targets(&fixture, &["items"]);
    let directory = tempfile::tempdir().unwrap();
    let csv = CsvOptions::default();
    let error = export_tables(
        test_guard(fixture.conn.clone()),
        &drivers_sqlite::SqliteDriver,
        &request(&tables, directory.path(), &csv, 10),
        &fixture.run,
        &CancellationToken::new(),
        |_, _| {},
    )
    .expect_err("an unsupported snapshot must be refused");
    assert!(error.to_lowercase().contains("snapshot"), "{error}");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
}

fn test_guard(conn: Arc<dyn Connection>) -> Arc<bookie_policy::PolicyGuard> {
    Arc::new(bookie_policy::PolicyGuard::new(
        conn,
        bookie_policy::GuardContext {
            connection_id: uuid::Uuid::nil(),
            connection_name: "test".into(),
            driver_id: "sqlite".into(),
            environment: bookie_core::Environment::Local,
            read_only: false,
            principal: bookie_policy::Principal::human_gui(),
            policy: Arc::new(bookie_policy::PolicyConfig::default()),
            approval: Arc::new(bookie_policy::AutoApproveSink),
            audit: Arc::new(bookie_policy::NullAuditSink),
            audit_state: Arc::new(bookie_policy::AuditState::new()),
        },
    ))
}

#[tokio::test]
async fn metadata_preparation_keeps_target_identity_and_honors_cancellation() {
    let connection = drivers_sqlite::SqliteDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let token = CancellationToken::new();
    let control = crate::operation_control::bounded_with(5, token.clone());
    connection
        .execute_controlled("CREATE TABLE orders (id INTEGER, name TEXT)", &control)
        .await
        .unwrap();
    let table = TableInfo {
        schema: None,
        name: "orders".into(),
    };
    let targets = prepare_targets(connection.as_ref(), vec![table.clone()], &control)
        .await
        .unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].table, table.name);
    assert_eq!(targets[0].schema, table.schema);
    assert_eq!(
        targets[0]
            .columns
            .iter()
            .map(|column| column.name.as_str())
            .collect::<Vec<_>>(),
        ["id", "name"]
    );
    token.cancel();
    assert!(
        prepare_targets(connection.as_ref(), vec![table], &control)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn export_targets_preserve_normalization_distinct_table_and_column_names() {
    let connection = drivers_sqlite::SqliteDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let names = ["caf\u{e9}", "cafe\u{301}"];
    for name in names {
        let quoted = bookie_core::sql_dialect::quote_ident("sqlite", name);
        connection
            .execute(&format!("CREATE TABLE {quoted} ({quoted} INTEGER)"))
            .await
            .unwrap();
    }
    let tables = names
        .into_iter()
        .map(|name| TableInfo {
            schema: None,
            name: name.into(),
        })
        .collect();
    let targets = prepare_targets(connection.as_ref(), tables, &crate::operation_control::bounded(5))
        .await
        .unwrap();
    assert_eq!(targets.len(), 2);
    for name in names {
        assert!(
            targets
                .iter()
                .any(|target| target.table == name && target.columns[0].name == name)
        );
    }
}
