#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{connect, start_mariadb, start_mysql};
use bookie_core::sql_ddl::{DraftColumn, build_alter_column};
use bookie_core::{ConnectOptions, Value};

#[tokio::test]
#[ignore = "requires docker"]
async fn a_structure_alter_preserves_a_quoted_string_default() {
    let (_container, options) = start_mysql().await;
    let connection = connect(options).await;
    connection
        .execute("CREATE TABLE default_probe (id INT PRIMARY KEY, label VARCHAR(40) DEFAULT 'it''s')")
        .await
        .unwrap();
    let columns = connection.fetch_columns(None, "default_probe").await.unwrap();
    let mut draft = DraftColumn::from_info(columns.into_iter().find(|column| column.name == "label").unwrap());
    draft.comment = Some("changed".into());
    for statement in build_alter_column("mysql", None, "default_probe", &draft).unwrap() {
        connection.execute(&statement).await.unwrap();
    }
    connection
        .execute("INSERT INTO default_probe (id) VALUES (1)")
        .await
        .unwrap();
    let rows = connection
        .query("SELECT label FROM default_probe WHERE id = 1")
        .await
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Text("it's".into())]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_structure_alter_keeps_on_update_current_timestamp() {
    let (_container, options) = start_mysql().await;
    let connection = connect(options).await;
    connection
        .execute(
            "CREATE TABLE audit (id INT PRIMARY KEY, updated_at TIMESTAMP(3) NOT NULL \
             DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3))",
        )
        .await
        .unwrap();
    let columns = connection.fetch_columns(None, "audit").await.unwrap();
    let mut draft = DraftColumn::from_info(columns.into_iter().find(|column| column.name == "updated_at").unwrap());
    draft.comment = Some("last write".into());

    for statement in build_alter_column("mysql", None, "audit", &draft).unwrap() {
        connection.execute(&statement).await.unwrap();
    }

    let extra = connection
        .query(
            "SELECT LOWER(extra) FROM information_schema.columns \
             WHERE table_schema = DATABASE() AND table_name = 'audit' AND column_name = 'updated_at'",
        )
        .await
        .unwrap()
        .rows;
    let Value::Text(extra) = &extra[0][0] else {
        panic!("extra is text: {extra:?}")
    };
    assert!(extra.contains("on update current_timestamp(3)"), "{extra}");
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_structure_alter_keeps_the_column_check_enforced() {
    let (_container, options) = start_mysql().await;
    let connection = connect(options).await;
    connection.execute("CREATE TABLE checked_amount (id INT PRIMARY KEY, amount INT NOT NULL, CONSTRAINT positive_amount CHECK (amount > 0))").await.unwrap();
    connection
        .execute("INSERT INTO checked_amount VALUES (1, 10)")
        .await
        .unwrap();
    let columns = connection.fetch_columns(None, "checked_amount").await.unwrap();
    let mut draft = DraftColumn::from_info(columns.into_iter().find(|column| column.name == "amount").unwrap());
    draft.comment = Some("positive only".into());
    for statement in build_alter_column("mysql", None, "checked_amount", &draft).unwrap() {
        connection.execute(&statement).await.unwrap();
    }
    let error = connection
        .execute("INSERT INTO checked_amount VALUES (2, -1)")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("positive_amount"), "{error}");
    assert_eq!(
        connection
            .query("SELECT id, amount FROM checked_amount")
            .await
            .unwrap()
            .rows,
        vec![vec![Value::Int(1), Value::Int(10)]]
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_structure_alter_keeps_the_srid_of_a_spatial_column() {
    let (_container, options) = start_mysql().await;
    let connection = connect(options).await;
    connection
        .execute("CREATE TABLE places (id INT PRIMARY KEY, spot POINT SRID 4326 NOT NULL)")
        .await
        .unwrap();
    let columns = connection.fetch_columns(None, "places").await.unwrap();
    let mut draft = DraftColumn::from_info(columns.into_iter().find(|column| column.name == "spot").unwrap());
    draft.comment = Some("where".into());

    for statement in build_alter_column("mysql", None, "places", &draft).unwrap() {
        connection.execute(&statement).await.unwrap();
    }

    let srid = connection
        .query(
            "SELECT srs_id FROM information_schema.st_geometry_columns \
             WHERE table_schema = DATABASE() AND table_name = 'places' AND column_name = 'spot'",
        )
        .await
        .unwrap()
        .rows;
    assert_eq!(srid, vec![vec![Value::Int(4326)]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_structure_alter_keeps_a_column_invisible() {
    let (_container, options) = start_mysql().await;
    let connection = connect(options).await;
    connection
        .execute("CREATE TABLE hidden (id INT PRIMARY KEY, secret INT INVISIBLE)")
        .await
        .unwrap();
    let columns = connection.fetch_columns(None, "hidden").await.unwrap();
    let mut draft = DraftColumn::from_info(columns.into_iter().find(|column| column.name == "secret").unwrap());
    draft.comment = Some("internal".into());

    for statement in build_alter_column("mysql", None, "hidden", &draft).unwrap() {
        connection.execute(&statement).await.unwrap();
    }

    let extra = connection
        .query(
            "SELECT LOWER(extra) FROM information_schema.columns \
             WHERE table_schema = DATABASE() AND table_name = 'hidden' AND column_name = 'secret'",
        )
        .await
        .unwrap()
        .rows;
    let Value::Text(extra) = &extra[0][0] else {
        panic!("extra is text: {extra:?}")
    };
    assert!(extra.contains("invisible"), "{extra}");
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_structure_alter_keeps_the_expression_of_a_generated_column() {
    let (_container, options) = start_mysql().await;
    generated_columns_survive_alter(options, false).await;
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_structure_alter_keeps_the_expression_of_a_generated_column_with_no_backslash_escapes() {
    let (_container, options) = start_mysql().await;
    generated_columns_survive_alter(options, true).await;
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_mariadb_structure_alter_keeps_the_expression_of_a_generated_column() {
    let (_container, options) = start_mariadb().await;
    generated_columns_survive_alter(options, false).await;
}

async fn generated_columns_survive_alter(options: ConnectOptions, no_backslash_escapes: bool) {
    if no_backslash_escapes {
        // The driver connection is a pool, so SET SESSION followed by another
        // pooled operation may land on a different server session. Set the
        // disposable server default before creating the test pool instead.
        let admin = connect(options.clone()).await;
        admin
            .execute("SET GLOBAL sql_mode = CONCAT(@@GLOBAL.sql_mode, ',NO_BACKSLASH_ESCAPES')")
            .await
            .unwrap();
        admin.close().await.unwrap();
    }
    let connection = connect(options).await;
    let quoted_expression = if no_backslash_escapes {
        // MySQL cannot reopen a stored apostrophe literal created under the
        // default mode after switching this session to NO_BACKSLASH_ESCAPES.
        // Use the equivalent charset-explicit form that is valid in that mode.
        "CONCAT(CONVERT(X'637573746F6D6572277320' USING latin1), a)"
    } else {
        "CONCAT('customer''s ', a)"
    };
    connection
        .execute(&format!(
            "CREATE TABLE totals (id INT PRIMARY KEY, a INT NOT NULL, b INT NOT NULL, \
             stored_sum INT GENERATED ALWAYS AS (a + b) STORED, virtual_sum INT GENERATED ALWAYS AS (a * b) VIRTUAL, \
             quoted_label VARCHAR(80) GENERATED ALWAYS AS ({quoted_expression}) STORED)"
        ))
        .await
        .unwrap();
    if no_backslash_escapes {
        let mode = connection.query("SELECT @@SESSION.sql_mode").await.unwrap();
        let Value::Text(mode) = &mode.rows[0][0] else {
            panic!("session sql_mode is text: {mode:?}");
        };
        assert!(mode.split(',').any(|value| value.trim() == "NO_BACKSLASH_ESCAPES"));
    }
    let columns = connection.fetch_columns(None, "totals").await.unwrap();

    for name in ["stored_sum", "virtual_sum", "quoted_label"] {
        let mut draft = DraftColumn::from_info(columns.iter().find(|column| column.name == name).unwrap().clone());
        draft.comment = Some("derived".into());
        for statement in build_alter_column("mysql", None, "totals", &draft).unwrap() {
            connection.execute(&statement).await.unwrap();
        }
    }

    let kept = connection
        .query(
            "SELECT column_name, LOWER(extra), generation_expression FROM information_schema.columns \
             WHERE table_schema = DATABASE() AND table_name = 'totals' \
             AND column_name IN ('stored_sum', 'virtual_sum', 'quoted_label') \
             ORDER BY FIELD(column_name, 'stored_sum', 'virtual_sum', 'quoted_label')",
        )
        .await
        .unwrap()
        .rows;
    let text = |row: usize, col: usize| match &kept[row][col] {
        Value::Text(text) => text.clone(),
        other => panic!("text expected, got {other:?}"),
    };
    assert!(text(0, 1).contains("stored generated") && text(0, 2).contains("a") && text(0, 2).contains('+'));
    assert!(text(1, 1).contains("virtual generated") && text(1, 2).contains('*'));
    assert!(text(2, 1).contains("stored generated") && !text(2, 2).is_empty());
    connection
        .execute("INSERT INTO totals (id, a, b) VALUES (1, 7, 3), (2, 9, 4)")
        .await
        .unwrap();
    let result = connection
        .query("SELECT stored_sum, virtual_sum, quoted_label FROM totals ORDER BY id")
        .await
        .unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![Value::Int(10), Value::Int(21), Value::Text("customer's 7".into())],
            vec![Value::Int(13), Value::Int(36), Value::Text("customer's 9".into())],
        ],
    );
}
