#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_app_services::browse_query::{BrowseTarget, PageQuery};
use bookie_core::{ColumnInfo, ConnectOptions, Connection, DatabaseDriver, FilterSet, TlsConfig, Value};
use secrecy::SecretString;
use testcontainers::ImageExt;
use testcontainers_modules::testcontainers::runners::AsyncRunner;

const MYSQL_TEST_TAG: &str = "8.4.13";
const MSSQL_TEST_TAG: &str = "2022-CU23-ubuntu-22.04";
const ROWS: i64 = 7_000;
const PAGE: u64 = 5_000;
const DIGITS: &str = "(SELECT 0 d UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 \
                      UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9)";

fn columns() -> [ColumnInfo; 2] {
    let column = |name: &str, data_type: &str, primary_key: bool| ColumnInfo {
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
    };
    [column("id", "int", true), column("label", "varchar", false)]
}

async fn paged_ids(driver_id: &str, connection: &dyn Connection, table: &str) -> Vec<i64> {
    let columns = columns();
    let filter = FilterSet::default();
    let target = BrowseTarget {
        driver_id,
        schema: None,
        table,
        columns: &columns,
        filter: &filter,
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: false,
    };
    let mut ids = Vec::new();
    for offset in [0, PAGE] {
        let PageQuery::Sql(query) = target.page_ordered(offset, PAGE, &[], None).unwrap() else {
            panic!("{driver_id}: a keyed page must run as SQL");
        };
        let page = connection.query_params(&query.sql, &query.params).await.unwrap();
        ids.extend(page.rows.iter().map(|row| match row[0] {
            Value::Int(id) => id,
            ref other => panic!("{driver_id}: unexpected id {other:?}"),
        }));
    }
    ids
}

#[tokio::test]
#[ignore = "requires docker"]
async fn mysql_keyed_pages_follow_the_key_on_an_insertion_ordered_table() {
    let container = testcontainers_modules::mysql::Mysql::default()
        .with_tag(MYSQL_TEST_TAG)
        .with_env_var("MYSQL_ROOT_PASSWORD", "bookie_test")
        .with_cmd([
            "--mysql-native-password=ON",
            "--authentication-policy=mysql_native_password",
        ])
        .with_startup_timeout(std::time::Duration::from_secs(180))
        .start()
        .await
        .unwrap();
    let connection = drivers_mysql::MysqlDriver
        .connect(ConnectOptions {
            host: container.get_host().await.unwrap().to_string(),
            port: container.get_host_port_ipv4(3306).await.unwrap(),
            database: "test".into(),
            username: "root".into(),
            password: SecretString::from("bookie_test"),
            tls: TlsConfig::disabled(),
            ..Default::default()
        })
        .await
        .unwrap();
    connection
        .execute("CREATE TABLE keyed (id INT PRIMARY KEY, label VARCHAR(20)) ENGINE=MyISAM")
        .await
        .unwrap();
    connection
        .execute(&format!(
            "INSERT INTO keyed SELECT n, CONCAT('row ', n) FROM ( \
             SELECT a.d * 1000 + b.d * 100 + c.d * 10 + e.d + 1 AS n FROM {DIGITS} a, {DIGITS} b, {DIGITS} c, {DIGITS} e \
             ) numbers WHERE n <= {ROWS} ORDER BY n DESC"
        ))
        .await
        .unwrap();
    let natural = connection.query("SELECT id, label FROM keyed LIMIT 1").await.unwrap();
    assert_eq!(
        natural.rows[0][0],
        Value::Int(ROWS),
        "an unordered scan follows insertion order"
    );

    assert_eq!(
        paged_ids("mysql", connection.as_ref(), "keyed").await,
        (1..=ROWS).collect::<Vec<_>>()
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn sql_server_keyed_pages_follow_the_key_on_a_heap_table() {
    let container = testcontainers_modules::mssql_server::MssqlServer::default()
        .with_accept_eula()
        .with_tag(MSSQL_TEST_TAG)
        .with_startup_timeout(std::time::Duration::from_secs(180))
        .start()
        .await
        .unwrap();
    let options = ConnectOptions {
        host: container.get_host().await.unwrap().to_string(),
        port: container.get_host_port_ipv4(1433).await.unwrap(),
        database: "master".into(),
        username: "sa".into(),
        password: SecretString::new(
            testcontainers_modules::mssql_server::MssqlServer::DEFAULT_SA_PASSWORD
                .to_string()
                .into(),
        ),
        tls: TlsConfig::disabled(),
        ..Default::default()
    };
    let mut connection = None;
    for _ in 0..60 {
        if let Ok(opened) = drivers_mssql::MssqlDriver.connect(options.clone()).await
            && opened.query("SELECT 1").await.is_ok()
        {
            connection = Some(opened);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    let connection = connection.expect("SQL Server accepts a login");
    connection
        .execute("CREATE TABLE keyed (id INT NOT NULL PRIMARY KEY NONCLUSTERED, label VARCHAR(20))")
        .await
        .unwrap();
    connection
        .execute(&format!(
            "WITH n(i) AS (SELECT {ROWS} UNION ALL SELECT i - 1 FROM n WHERE i > 1) \
             INSERT INTO keyed SELECT i, CONCAT('row ', i) FROM n OPTION (MAXRECURSION 0)"
        ))
        .await
        .unwrap();

    assert_eq!(
        paged_ids("mssql", connection.as_ref(), "keyed").await,
        (1..=ROWS).collect::<Vec<_>>()
    );
}
