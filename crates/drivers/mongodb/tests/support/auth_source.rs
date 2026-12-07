#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{MONGO_TAG, MongodbDriver, opts};
use bookie_core::{DatabaseDriver, DriverError};
use testcontainers::ImageExt;
use testcontainers_modules::mongo::Mongo;
use testcontainers_modules::testcontainers::runners::AsyncRunner;

#[tokio::test]
#[ignore = "requires docker"]
async fn a_user_defined_in_admin_connects_to_another_database_through_the_auth_source() {
    let container = Mongo::default()
        .with_tag(MONGO_TAG)
        .with_env_var("MONGO_INITDB_ROOT_USERNAME", "bookie")
        .with_env_var("MONGO_INITDB_ROOT_PASSWORD", "correct-password")
        .start()
        .await
        .expect("start authenticated MongoDB");
    let host = container.get_host().await.expect("host").to_string();
    let port = container.get_host_port_ipv4(27017).await.expect("port");
    let mut options = opts(&host, port, "appdb");
    options.username = "bookie".into();
    options.password = secrecy::SecretString::new("correct-password".to_string().into());
    options.auth_source = Some("admin".into());

    let connected = tokio::time::timeout(std::time::Duration::from_secs(120), async {
        loop {
            match MongodbDriver.connect(options.clone()).await {
                Ok(connection) => break connection,
                Err(DriverError::ConnectionRefused) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
                Err(error) => panic!("the admin user must connect through authSource=admin: {error:?}"),
            }
        }
    })
    .await
    .expect("MongoDB must become ready within 120 seconds");
    connected.query(r#"db.things.find({})"#).await.unwrap();

    options.auth_source = None;
    let error = MongodbDriver
        .connect(options)
        .await
        .err()
        .expect("authenticating against appdb must fail");
    assert!(matches!(error, DriverError::AuthFailed), "{error:?}");
}

#[tokio::test]
#[ignore = "requires docker"]
async fn bounded_collection_listing_matches_existing_listing_for_read_role() {
    use mongodb::bson::doc;
    let container = Mongo::default()
        .with_tag(MONGO_TAG)
        .with_env_var("MONGO_INITDB_ROOT_USERNAME", "bookie")
        .with_env_var("MONGO_INITDB_ROOT_PASSWORD", "correct-password")
        .start()
        .await
        .expect("start authenticated MongoDB");
    let host = container.get_host().await.expect("host").to_string();
    let port = container.get_host_port_ipv4(27017).await.expect("port");
    let admin = mongodb::Client::with_uri_str(format!(
        "mongodb://bookie:correct-password@{host}:{port}/?authSource=admin"
    ))
    .await
    .expect("admin client");
    let db = admin.database("appdb");
    db.create_collection("visible").await.expect("create collection");
    admin
        .database("other_db")
        .create_collection("hidden")
        .await
        .expect("create a collection outside the reader's grants");
    db.run_command(
        doc! { "createUser": "reader", "pwd": "reader-password", "roles": [{ "role": "read", "db": "appdb" }] },
    )
    .await
    .expect("create reader");
    let mut options = opts(&host, port, "appdb");
    options.username = "reader".into();
    options.password = secrecy::SecretString::new("reader-password".to_owned().into());
    let connection = MongodbDriver.connect(options).await.expect("connect reader");
    let reader = mongodb::Client::with_uri_str(format!(
        "mongodb://reader:reader-password@{host}:{port}/?authSource=appdb"
    ))
    .await
    .expect("reader client");
    let (names, truncated) = reader
        .list_database_names()
        .sorted_prefix(1, |_| true)
        .await
        .expect("decode an exact-cap authorized catalog");
    assert_eq!(names, ["appdb"]);
    assert!(!truncated);
    let (names, truncated) = reader
        .list_database_names()
        .sorted_prefix(0, |_| true)
        .await
        .expect("decode a truncated authorized catalog");
    assert!(names.is_empty());
    assert!(truncated);
    let catalog = connection
        .list_databases_bounded_controlled(&bookie_core::OperationControl::with_timeout(
            std::time::Duration::from_secs(10),
        ))
        .await
        .expect("list the reader's visible databases");
    assert_eq!(catalog.items, ["appdb"]);
    assert!(!catalog.truncated);
    let existing = connection.list_tables().await;
    let bounded = connection
        .list_tables_bounded_controlled(&bookie_core::OperationControl::with_timeout(
            std::time::Duration::from_secs(10),
        ))
        .await;
    match (existing, bounded) {
        (Ok(existing), Ok(bounded)) => {
            assert_eq!(
                existing.iter().map(|table| &table.name).collect::<Vec<_>>(),
                bounded.items.iter().map(|table| &table.name).collect::<Vec<_>>()
            );
            assert!(!bounded.truncated);
        }
        (Err(_), Err(_)) => {}
        (existing, bounded) => panic!("listing outcomes differ: {existing:?} / {bounded:?}"),
    }
}
