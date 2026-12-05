use bookie_app_services::browse_query::{BrowseTarget, PageQuery};
use bookie_core::{FilterSet, Value};
use rust_decimal::prelude::ToPrimitive;

use super::{PASSWORD, connected, start_oracle};

const ROWS: i64 = 7_000;
const PAGE: u64 = 5_000;

async fn seed_descending(port: u16) {
    tokio::task::spawn_blocking(move || {
        let config = oracledb::Config::default()
            .set_credentials("system", PASSWORD)
            .set_connect_string(&format!("127.0.0.1:{port}/FREEPDB1"))
            .unwrap();
        let admin = oracledb::connect(config).unwrap();
        for statement in [
            "create table keyed (id number(10) primary key, label varchar2(20))".to_owned(),
            format!(
                "insert into keyed select {next} - level, 'row ' || ({next} - level) from dual connect by level <= {ROWS}",
                next = ROWS + 1
            ),
            "commit".to_owned(),
        ] {
            admin.execute(&statement, &[]).unwrap();
        }
    })
    .await
    .unwrap();
}

fn id(value: &Value) -> i64 {
    match value {
        Value::Int(id) => *id,
        Value::Decimal(id) => id.to_i64().unwrap(),
        other => panic!("unexpected id {other:?}"),
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn oracle_keyed_pages_follow_the_key_on_an_insertion_ordered_heap() {
    let (_container, port) = start_oracle().await;
    seed_descending(port).await;
    let connection = connected(port).await;
    let natural = connection
        .query("select /*+ FULL(keyed) */ id, label from keyed fetch first 1 rows only")
        .await
        .unwrap();
    assert_eq!(
        id(&natural.rows[0][0]),
        ROWS,
        "an unordered heap scan follows insertion order"
    );

    let columns = connection.fetch_columns(None, "KEYED").await.unwrap();
    assert!(columns.iter().any(|column| column.name == "ID" && column.primary_key));
    let filter = FilterSet::default();
    let target = BrowseTarget {
        driver_id: "oracle",
        schema: None,
        table: "KEYED",
        columns: &columns,
        filter: &filter,
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: false,
    };
    let mut ids = Vec::new();
    for offset in [0, PAGE] {
        let PageQuery::Sql(query) = target.page_ordered(offset, PAGE, &[], None).unwrap() else {
            panic!("a keyed Oracle page runs as SQL");
        };
        let page = connection.query_params(&query.sql, &query.params).await.unwrap();
        ids.extend(page.rows.iter().map(|row| id(&row[0])));
    }
    assert_eq!(ids, (1..=ROWS).collect::<Vec<_>>());
}
