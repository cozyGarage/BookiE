#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::{connect, start_mysql};
use bookie_core::Value;
use bookie_core::sql_ddl::{DraftColumn, build_alter_column};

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
    let connection = connect(options).await;
    connection
        .execute(
            "CREATE TABLE totals (id INT PRIMARY KEY, a INT NOT NULL, b INT NOT NULL, \
             stored_sum INT GENERATED ALWAYS AS (a + b) STORED, virtual_sum INT GENERATED ALWAYS AS (a * b) VIRTUAL, \
             quoted_label VARCHAR(80) GENERATED ALWAYS AS (CONCAT('customer''s ', a)) STORED)",
        )
        .await
        .unwrap();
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
             WHERE table_schema = DATABASE() AND table_name = 'totals' AND column_name LIKE '%\\_sum' ORDER BY column_name",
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
    connection
        .execute("INSERT INTO totals (id, a, b) VALUES (1, 7, 3)")
        .await
        .unwrap();
    let result = connection
        .query("SELECT stored_sum, virtual_sum, quoted_label FROM totals")
        .await
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![Value::Int(10), Value::Int(21), Value::Text("customer's 7".into())]],
    );
}
