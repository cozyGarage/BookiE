#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{connect, start_mysql};
use bookie_core::sql_dialect::build_optimistic_keyed_update;
use bookie_core::{ColumnInfo, DriverError, Value};

fn column(name: &str, data_type: &str, primary_key: bool) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
        nullable: !primary_key,
        primary_key,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_stale_edit_is_refused_when_another_writer_changed_only_case_or_accents() {
    let (_container, options) = start_mysql().await;
    let connection = connect(options).await;
    connection
        .execute("CREATE TABLE people (id INT PRIMARY KEY, name VARCHAR(20))")
        .await
        .unwrap();
    connection
        .execute("INSERT INTO people VALUES (1, 'ADA'), (2, 'Zoe')")
        .await
        .unwrap();
    let columns = [column("id", "int", true), column("name", "varchar(20)", false)];
    let edit = |id: i64, old: &str, new: &str| {
        let (sql, params) = build_optimistic_keyed_update(
            "mysql",
            None,
            "people",
            &columns,
            &[(1, Value::Text(old.into()), Value::Text(new.into()))],
            &[Value::Int(id)],
        )
        .unwrap();
        (sql, params)
    };

    let case_only = connection
        .execute_in_transaction_checked(&[edit(1, "Ada", "stale edit")], &[0])
        .await;
    let accent_only = connection
        .execute_in_transaction_checked(&[edit(2, "Zoé", "stale edit")], &[0])
        .await;
    let exact = connection
        .execute_in_transaction_checked(&[edit(2, "Zoe", "Zoë")], &[0])
        .await;

    assert!(
        matches!(case_only, Err(DriverError::Transaction { .. })),
        "{case_only:?}"
    );
    assert!(
        matches!(accent_only, Err(DriverError::Transaction { .. })),
        "{accent_only:?}"
    );
    assert_eq!(exact.unwrap(), vec![1]);
    let stored = connection.query("SELECT name FROM people ORDER BY id").await.unwrap();
    assert_eq!(
        stored.rows,
        vec![vec![Value::Text("ADA".into())], vec![Value::Text("Zoë".into())]]
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_single_precision_float_cell_can_be_edited_after_it_was_read() {
    let (_container, options) = start_mysql().await;
    let connection = connect(options).await;
    connection
        .execute("CREATE TABLE readings (id INT PRIMARY KEY, f FLOAT)")
        .await
        .unwrap();
    connection
        .execute("INSERT INTO readings VALUES (1, 0.1)")
        .await
        .unwrap();
    let read = connection.query("SELECT f FROM readings").await.unwrap();
    let original = read.rows[0][0].clone();
    assert_eq!(original, Value::Float(0.1));
    let columns = [column("id", "int", true), column("f", "float", false)];
    let (sql, params) = build_optimistic_keyed_update(
        "mysql",
        None,
        "readings",
        &columns,
        &[(1, original, Value::Float(0.2))],
        &[Value::Int(1)],
    )
    .unwrap();

    let affected = connection
        .execute_in_transaction_checked(&[(sql, params)], &[0])
        .await
        .expect("the edit of an unchanged FLOAT cell is accepted");

    assert_eq!(affected, vec![1]);
    let stored = connection.query("SELECT f FROM readings").await.unwrap();
    assert_eq!(stored.rows, vec![vec![Value::Float(0.2)]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn mariadb_empty_text_edits_survive_the_empty_string_is_null_mode() {
    let (_container, options) = super::start_mariadb().await;
    let setup = connect(options.clone()).await;
    setup
        .execute("CREATE TABLE notes (id INT PRIMARY KEY, note VARCHAR(20) NOT NULL, tag VARCHAR(20))")
        .await
        .unwrap();
    setup
        .execute("INSERT INTO notes VALUES (1, 'kept', 'x'), (2, 'kept', '')")
        .await
        .unwrap();
    setup
        .execute("SET GLOBAL sql_mode = 'EMPTY_STRING_IS_NULL'")
        .await
        .unwrap();
    setup.close().await.unwrap();
    let connection = connect(options).await;
    let columns = [
        column("id", "int", true),
        column("note", "varchar(20)", false),
        column("tag", "varchar(20)", false),
    ];
    let edit = |id: i64, column_index: usize, old: Value, new: &str| {
        build_optimistic_keyed_update(
            "mysql",
            None,
            "notes",
            &columns,
            &[(column_index, old, Value::Text(new.into()))],
            &[Value::Int(id)],
        )
        .unwrap()
    };

    let to_empty = connection
        .execute_in_transaction_checked(&[edit(1, 2, Value::Text("x".into()), "")], &[0])
        .await
        .expect("an edit to empty text is stored as empty text");
    let from_empty = connection
        .execute_in_transaction_checked(&[edit(2, 2, Value::Text(String::new()), "filled")], &[0])
        .await
        .expect("an edit of an empty cell finds the row");

    assert_eq!((to_empty, from_empty), (vec![1], vec![1]));
    let stored = connection
        .query("SELECT id, tag IS NULL, HEX(tag) FROM notes ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        stored.rows,
        vec![
            vec![Value::Int(1), Value::Int(0), Value::Text(String::new())],
            vec![Value::Int(2), Value::Int(0), Value::Text("66696C6C6564".into())],
        ]
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn an_empty_original_does_not_overwrite_a_concurrent_space() {
    let (_container, options) = super::start_mariadb().await;
    let setup = connect(options.clone()).await;
    setup
        .execute("SET GLOBAL sql_mode = 'EMPTY_STRING_IS_NULL'")
        .await
        .unwrap();
    setup.close().await.unwrap();
    let connection = connect(options).await;
    connection
        .execute("CREATE TABLE notes (id INT PRIMARY KEY, tag VARCHAR(20))")
        .await
        .unwrap();
    connection
        .execute("INSERT INTO notes VALUES (1, SPACE(1))")
        .await
        .unwrap();
    let columns = [column("id", "int", true), column("tag", "varchar(20)", false)];
    let statement = build_optimistic_keyed_update(
        "mysql",
        None,
        "notes",
        &columns,
        &[(1, Value::Text(String::new()), Value::Text("replacement".into()))],
        &[Value::Int(1)],
    )
    .unwrap();
    let result = connection.execute_in_transaction_checked(&[statement], &[0]).await;
    assert!(
        matches!(result, Err(DriverError::Transaction { source, .. }) if matches!(source.as_ref(), DriverError::ConcurrentModification))
    );
    assert_eq!(
        connection.query("SELECT HEX(tag) FROM notes").await.unwrap().rows,
        vec![vec![Value::Text("20".into())]]
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn filtering_a_float_column_by_its_own_value_finds_the_row() {
    use bookie_core::{FilterOp, FilterRule, FilterSet, FilterValue, build_filter_where};

    let (_container, options) = start_mysql().await;
    let connection = connect(options).await;
    connection
        .execute("CREATE TABLE readings (id INT PRIMARY KEY, f FLOAT)")
        .await
        .unwrap();
    connection
        .execute("INSERT INTO readings VALUES (1, 0.1), (2, 0.5)")
        .await
        .unwrap();
    let columns = [column("id", "int", true), column("f", "float", false)];
    let filter = |op: FilterOp| FilterSet {
        rules: vec![FilterRule {
            column: "f".into(),
            op,
            value: Some(FilterValue::Single("0.1".into())),
        }],
        ..Default::default()
    };

    let mut found = Vec::new();
    for op in [FilterOp::Eq, FilterOp::Gt] {
        let (clause, params) = build_filter_where("mysql", &columns, &filter(op)).unwrap().unwrap();
        let rows = connection
            .query_params(&format!("SELECT id FROM readings WHERE {clause} ORDER BY id"), &params)
            .await
            .unwrap();
        found.push(rows.rows);
    }

    assert_eq!(found[0], vec![vec![Value::Int(1)]]);
    assert_eq!(found[1], vec![vec![Value::Int(2)]]);
}
