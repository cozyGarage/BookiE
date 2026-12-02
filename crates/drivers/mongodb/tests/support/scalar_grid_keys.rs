use bookie_core::{DatabaseDriver, Value};
use drivers_mongodb::MongodbDriver;
use mongodb::bson::{Bson, Document, doc};

#[tokio::test]
#[ignore = "requires docker"]
async fn value_contract_scalar_mongodb_ids_survive_grid_edit_and_delete() {
    let (_container, host, port) = super::start_mongo().await;
    let client = mongodb::Client::with_uri_str(format!("mongodb://{host}:{port}/appdb"))
        .await
        .expect("connect native fixture client");
    let collection = client.database("appdb").collection::<Document>("scalar_grid_keys");
    let identifiers = [
        (Bson::Int32(101), "integer"),
        (Bson::String("text-id".into()), "text"),
        (Bson::Boolean(true), "boolean"),
        (Bson::Double(103.5), "finite-float"),
    ];
    collection
        .insert_many(
            identifiers
                .iter()
                .map(|(id, label)| doc! { "_id": id.clone(), "label": label, "payload": "before" }),
        )
        .await
        .expect("seed scalar MongoDB ids");

    let connection = MongodbDriver
        .connect(super::opts(&host, port, "appdb"))
        .await
        .expect("connect driver");
    let before = connection
        .query("db.scalar_grid_keys.find({})")
        .await
        .expect("read grid rows");
    let id_index = before.columns.iter().position(|column| column.name == "_id").unwrap();
    let label_index = before.columns.iter().position(|column| column.name == "label").unwrap();
    let payload_index = before
        .columns
        .iter()
        .position(|column| column.name == "payload")
        .unwrap();
    assert!(before.columns[id_index].primary_key);
    assert_eq!(before.columns[id_index].data_type, "mixed");

    let updates = identifiers
        .iter()
        .map(|(_, label)| {
            let row = before
                .rows
                .iter()
                .find(|row| row[label_index] == Value::Text((*label).into()))
                .expect("find row by non-key label");
            bookie_core::sql_dialect::build_mongodb_keyed_update(
                Some("appdb"),
                "scalar_grid_keys",
                &before.columns,
                &[(
                    payload_index,
                    row[payload_index].clone(),
                    Value::Text(format!("after-{label}")),
                )],
                &[row[id_index].clone()],
            )
            .expect("build keyed grid edit")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        connection.execute_in_transaction(&updates).await.unwrap(),
        [1, 1, 1, 1],
        "every scalar key edits exactly its own row"
    );

    for (id, label) in &identifiers {
        let persisted = collection
            .find_one(doc! { "_id": id.clone() })
            .await
            .expect("read edited row")
            .expect("original native id remains present");
        assert_eq!(persisted.get_str("label").unwrap(), *label);
        assert_eq!(persisted.get_str("payload").unwrap(), format!("after-{label}"));
    }

    let after = connection
        .query("db.scalar_grid_keys.find({})")
        .await
        .expect("read edited rows before delete");
    let after_label_index = after.columns.iter().position(|column| column.name == "label").unwrap();
    let after_id_index = after.columns.iter().position(|column| column.name == "_id").unwrap();
    let deletes = identifiers
        .iter()
        .map(|(_, label)| {
            let row = after
                .rows
                .iter()
                .find(|row| row[after_label_index] == Value::Text((*label).into()))
                .expect("find edited row by label");
            bookie_core::sql_dialect::build_mongodb_keyed_delete(
                Some("appdb"),
                "scalar_grid_keys",
                &after.columns,
                row,
                &[row[after_id_index].clone()],
            )
            .expect("build keyed grid delete")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        connection.execute_in_transaction(&deletes).await.unwrap(),
        [1, 1, 1, 1],
        "every scalar key deletes exactly its own row"
    );
    for (id, _) in &identifiers {
        assert!(
            collection.find_one(doc! { "_id": id.clone() }).await.unwrap().is_none(),
            "deleted native id {id:?} must be absent"
        );
    }
}
