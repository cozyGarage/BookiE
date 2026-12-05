use std::process::Command;

use bookie_core::{DatabaseDriver, Value, export::MongoShellTarget};
use drivers_mongodb::MongodbDriver;
use mongodb::bson::{Binary, Bson, DateTime, Decimal128, Document, doc, oid::ObjectId, spec::BinarySubtype};

#[tokio::test]
#[ignore = "requires Docker and mongosh in the MongoDB test image"]
async fn mongo_shell_export_round_trips_bson_types_through_mongosh() {
    let (container, host, port) = super::start_mongo().await;
    let client = mongodb::Client::with_uri_str(format!("mongodb://{host}:{port}/appdb"))
        .await
        .expect("connect native MongoDB client");
    let source = client.database("appdb").collection::<Document>("shell_export_source");
    let id = ObjectId::parse_str("64b64c7b2c8e8d2f4d0a1234").expect("valid ObjectId fixture");
    let decimal = "12345678901234567890.1234567890123"
        .parse::<Decimal128>()
        .expect("valid Decimal128 fixture");
    let date = DateTime::from_millis(1_234_567_890_123);
    let nested = doc! {
        "large_integer": Bson::Int64(9_007_199_254_740_993),
        "explicit_null": Bson::Null,
        "unicode": "数据库🙂 — café",
    };
    source
        .insert_many([
            doc! {
                "_id": "a",
                "int32": Bson::Int32(-17),
                "int64": Bson::Int64(9_007_199_254_740_993),
                "negative_zero": Bson::Double(-0.0),
                "not_a_number": Bson::Double(f64::NAN),
                "decimal": decimal,
                "date": date,
                "object_id": id,
                "generic_binary": Binary { subtype: BinarySubtype::Generic, bytes: vec![0, 255, 65] },
                "uuid_binary": Binary { subtype: BinarySubtype::Uuid, bytes: (0..16).collect() },
                "nested": nested.clone(),
                "maybe": Bson::Null,
            },
            doc! { "_id": "b", "maybe": "text" },
            doc! { "_id": "c" },
        ])
        .await
        .expect("insert source BSON fixtures");

    let connection = MongodbDriver
        .connect(super::opts(&host, port, "appdb"))
        .await
        .expect("connect BookiE MongoDB driver");
    let result = connection
        .query("db.shell_export_source.find({})")
        .await
        .expect("read source values through BookiE");
    let rows = result.rows.iter().map(<[Value]>::to_vec).collect::<Vec<_>>();
    let columns = result.columns.clone();
    assert!(
        columns
            .iter()
            .any(|column| column.name == "maybe" && column.data_type == "mixed"),
        "fixture must exercise the mixed metadata path: {columns:?}"
    );
    assert!(rows.iter().any(|row| row.iter().any(Value::is_missing_field)));

    let directory = tempfile::tempdir().expect("temporary script directory");
    let script_path = directory.path().join("mongo-export.js");
    let mut pages = [rows].into_iter();
    bookie_core::export::write_mongo_shell_paged_file_no_replace(
        &script_path,
        &columns,
        &MongoShellTarget {
            collection: "shell_export_target",
        },
        || Ok(pages.next()),
        || false,
        |_| {},
    )
    .expect("generate mongosh script");

    let container_script = "/root/bookie-mongo-export.js";
    let copy = Command::new("docker")
        .args(["cp"])
        .arg(&script_path)
        .arg(format!("{}:{container_script}", container.id()))
        .output()
        .expect("copy generated script into MongoDB container");
    assert!(
        copy.status.success(),
        "docker cp failed: {}{}",
        String::from_utf8_lossy(&copy.stdout),
        String::from_utf8_lossy(&copy.stderr)
    );
    let output = Command::new("docker")
        .args([
            "exec",
            container.id(),
            "mongosh",
            "--quiet",
            "mongodb://127.0.0.1:27017/appdb",
            "--file",
            container_script,
        ])
        .output()
        .expect("execute generated script through mongosh");
    assert!(
        output.status.success(),
        "mongosh failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let target = client.database("appdb").collection::<Document>("shell_export_target");
    let first = target
        .find_one(doc! { "_id": "a" })
        .await
        .expect("find exported first document")
        .expect("exported first document exists");
    assert_eq!(first.get_i32("int32").unwrap(), -17);
    assert_eq!(
        first.get("int64"),
        Some(&Bson::Int64(9_007_199_254_740_993)),
        "mongosh must preserve the int64 tag: {first:?}"
    );
    assert!(first.get_f64("negative_zero").unwrap().is_sign_negative());
    assert!(first.get_f64("not_a_number").unwrap().is_nan());
    assert_eq!(first.get_decimal128("decimal").unwrap(), &decimal);
    assert_eq!(first.get_datetime("date").unwrap(), &date);
    assert_eq!(first.get_object_id("object_id").unwrap(), id);
    assert_eq!(first.get_binary_generic("generic_binary").unwrap(), &[0, 255, 65]);
    assert_eq!(
        first.get("uuid_binary"),
        Some(&Bson::Binary(Binary {
            subtype: BinarySubtype::Uuid,
            bytes: (0..16).collect(),
        }))
    );
    assert_eq!(first.get_document("nested").unwrap(), &nested);
    assert_eq!(first.get("maybe"), Some(&Bson::Null));

    let second = target
        .find_one(doc! { "_id": "b" })
        .await
        .expect("find exported second document")
        .expect("exported second document exists");
    assert_eq!(second.get_str("maybe").unwrap(), "text");
    let third = target
        .find_one(doc! { "_id": "c" })
        .await
        .expect("find exported third document")
        .expect("exported third document exists");
    assert!(!third.contains_key("maybe"));
}
