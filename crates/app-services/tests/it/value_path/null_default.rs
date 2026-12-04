use bookie_app_services::cell_save_plan::{CellChange, SaveTarget, plan_cell_saves, plan_row_insert_named};
use bookie_app_services::value_input::{
    ParseHooks, parse_grid_cell_input_with_style, parse_input_for_column, parse_pasted_cell_with_style,
};
use bookie_core::{Connection, Value};

use super::runner::Engine;

const TABLE: &str = "bookie_null_default_contract";

pub async fn assert_native_contract(engine: &Engine<'_>) {
    let connection = engine.connection.as_ref();
    connection
        .execute(&format!("DROP TABLE IF EXISTS {TABLE}"))
        .await
        .unwrap();
    connection
        .execute(&format!(
            "CREATE TABLE {TABLE} (id INTEGER PRIMARY KEY, label VARCHAR(40) NULL DEFAULT 'fallback', \
             required_value VARCHAR(40) NOT NULL DEFAULT 'required-default')"
        ))
        .await
        .unwrap();

    let columns = connection.fetch_columns(None, TABLE).await.unwrap();
    let hooks = ParseHooks::new(
        engine.driver.capabilities().enum_input_style,
        engine.driver.value_input_capabilities(),
    );
    let target = SaveTarget {
        driver_id: engine.id,
        schema: None,
        table: TABLE,
        columns: &columns,
    };
    assert_columns(&columns);
    insert_contract_rows(connection, target, &hooks).await;
    reject_required_null(connection, target, &hooks).await;
    update_contract_rows(connection, target, &hooks).await;
    assert_stored_values(connection).await;
    assert_json_copy(engine).await;
}

async fn assert_json_copy(engine: &Engine<'_>) {
    let result = engine
        .connection
        .query(&format!("SELECT id, label, required_value FROM {TABLE} ORDER BY id"))
        .await
        .unwrap();
    let context = bookie_app_services::result_copy::CopyContext {
        columns: &result.columns,
        driver_id: engine.id,
        target: None,
        column: 1,
    };
    let copied = bookie_app_services::result_copy::render(
        bookie_app_services::result_copy::CopyFormat::Json,
        &context,
        &result.rows,
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&copied.text).unwrap();
    assert_eq!(
        parsed,
        serde_json::json!([
            {"id": 1, "label": null, "required_value": "required-default"},
            {"id": 2, "label": null, "required_value": "required-default"},
            {"id": 3, "label": "NULL", "required_value": "required-default"},
            {"id": 4, "label": "", "required_value": "required-default"}
        ])
    );
}

fn assert_columns(columns: &[bookie_core::ColumnInfo]) {
    let label = columns.iter().find(|column| column.name == "label").unwrap();
    let required = columns.iter().find(|column| column.name == "required_value").unwrap();
    assert!(label.nullable);
    assert!(label.default_value.is_some());
    assert!(!required.nullable);
    assert!(required.default_value.is_some());
    assert_eq!(
        parse_input_for_column("", Some(required)),
        Ok(Value::Text(String::new()))
    );
}

async fn insert_contract_rows(connection: &dyn Connection, target: SaveTarget<'_>, hooks: &ParseHooks) {
    insert(
        connection,
        target,
        hooks,
        &[
            field("id", Some("1")),
            field("label", Some("")),
            field("required_value", Some("")),
        ],
    )
    .await;
    insert(
        connection,
        target,
        hooks,
        &[
            field("id", Some("2")),
            field("label", None),
            field("required_value", Some("")),
        ],
    )
    .await;
    insert(
        connection,
        target,
        hooks,
        &[field("id", Some("3")), field("label", Some("NULL"))],
    )
    .await;
    insert(
        connection,
        target,
        hooks,
        &[field("id", Some("4")), field("label", Some("seed"))],
    )
    .await;
}

async fn insert(
    connection: &dyn Connection,
    target: SaveTarget<'_>,
    hooks: &ParseHooks,
    fields: &[(String, Option<String>)],
) {
    let plan = plan_row_insert_named(target, fields, hooks).unwrap();
    connection.execute_in_transaction(&plan.statements).await.unwrap();
}

fn field(name: &str, value: Option<&str>) -> (String, Option<String>) {
    (name.to_owned(), value.map(str::to_owned))
}

async fn reject_required_null(connection: &dyn Connection, target: SaveTarget<'_>, hooks: &ParseHooks) {
    let result = plan_row_insert_named(target, &[field("id", Some("5")), field("required_value", None)], hooks);
    assert!(
        result.is_err(),
        "explicit NULL must not override a required column default"
    );
    let rows = connection
        .query(&format!("SELECT id FROM {TABLE} ORDER BY id"))
        .await
        .unwrap();
    assert_eq!(
        rows.rows,
        vec![
            vec![Value::Int(1)],
            vec![Value::Int(2)],
            vec![Value::Int(3)],
            vec![Value::Int(4)]
        ],
        "refused insert must not reach the database"
    );
}

async fn update_contract_rows(connection: &dyn Connection, target: SaveTarget<'_>, hooks: &ParseHooks) {
    let grid_columns: Vec<String> = target.columns.iter().map(|column| column.name.clone()).collect();
    let label = target.columns.iter().find(|column| column.name == "label").unwrap();
    let null = parse_grid_cell_input_with_style("", Some(label), hooks, Some(&Value::Text("fallback".into()))).unwrap();
    assert_eq!(null, Value::Null);
    save_cell(
        connection,
        target,
        &grid_columns,
        1,
        Value::Text("fallback".into()),
        null,
    )
    .await;

    let empty = parse_pasted_cell_with_style(Some(""), Some(label), hooks, Some(&Value::Text("seed".into()))).unwrap();
    assert_eq!(empty, Value::Text(String::new()));
    save_cell(connection, target, &grid_columns, 4, Value::Text("seed".into()), empty).await;
}

async fn save_cell(
    connection: &dyn Connection,
    target: SaveTarget<'_>,
    grid_columns: &[String],
    id: i64,
    original_label: Value,
    value: Value,
) {
    let original_row = vec![Value::Int(id), original_label, Value::Text("required-default".into())];
    let plan = plan_cell_saves(
        target,
        grid_columns,
        &[CellChange {
            original_row,
            column: 1,
            new_value: value,
        }],
    )
    .unwrap();
    connection.execute_in_transaction(&plan.statements).await.unwrap();
}

async fn assert_stored_values(connection: &dyn Connection) {
    let rows = connection
        .query(&format!("SELECT id, label, required_value FROM {TABLE} ORDER BY id"))
        .await
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![
            vec![Value::Int(1), Value::Null, Value::Text("required-default".into())],
            vec![Value::Int(2), Value::Null, Value::Text("required-default".into())],
            vec![
                Value::Int(3),
                Value::Text("NULL".into()),
                Value::Text("required-default".into())
            ],
            vec![
                Value::Int(4),
                Value::Text(String::new()),
                Value::Text("required-default".into())
            ],
        ]
    );
}

#[cfg(test)]
mod tests {
    use bookie_core::{ConnectOptions, DatabaseDriver, TlsConfig};
    use secrecy::SecretString;
    use testcontainers::GenericImage;
    use testcontainers::ImageExt;
    use testcontainers::core::{IntoContainerPort, WaitFor};
    use testcontainers_modules::testcontainers::runners::AsyncRunner;

    use super::*;

    #[tokio::test]
    async fn sqlite_null_default_intents_survive_insert_and_edit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("null-default.db");
        std::fs::File::create(&path).unwrap();
        let connection = drivers_sqlite::SqliteDriver
            .connect(ConnectOptions {
                database: path.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let engine = Engine {
            id: "sqlite",
            driver: &drivers_sqlite::SqliteDriver,
            connection: super::super::guarded("sqlite", connection),
        };
        assert_native_contract(&engine).await;
        engine
            .connection
            .execute("CREATE TABLE long_edit (id INTEGER PRIMARY KEY, body TEXT)")
            .await
            .unwrap();
        engine
            .connection
            .execute("INSERT INTO long_edit VALUES (1, 'old')")
            .await
            .unwrap();
        let columns = engine.connection.fetch_columns(None, "long_edit").await.unwrap();
        let target = SaveTarget {
            driver_id: "sqlite",
            schema: None,
            table: "long_edit",
            columns: &columns,
        };
        let text = "long-é-".repeat(2_000);
        let plan = plan_cell_saves(
            target,
            &["id".into(), "body".into()],
            &[CellChange {
                original_row: vec![Value::Int(1), Value::Text("old".into())],
                column: 1,
                new_value: Value::Text(text.clone()),
            }],
        )
        .unwrap();
        engine
            .connection
            .execute_in_transaction(&plan.statements)
            .await
            .unwrap();
        let stored = engine
            .connection
            .query("SELECT body FROM long_edit WHERE id = 1")
            .await
            .unwrap();
        assert_eq!(stored.rows, vec![vec![Value::Text(text)]]);
        let result = engine
            .connection
            .query("SELECT zeroblob(8192) AS payload")
            .await
            .unwrap();
        let context = bookie_app_services::result_copy::CopyContext {
            columns: &result.columns,
            driver_id: "sqlite",
            target: None,
            column: 0,
        };
        let copied = bookie_app_services::result_copy::render(
            bookie_app_services::result_copy::CopyFormat::Json,
            &context,
            &result.rows,
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&copied.text).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!([{"payload": format!("\\x{}", "00".repeat(8192))}])
        );
    }

    #[tokio::test]
    #[ignore = "requires docker"]
    async fn mariadb_null_default_intents_survive_insert_and_edit() {
        let container = GenericImage::new("mariadb", "11")
            .with_exposed_port(3306.tcp())
            .with_wait_for(WaitFor::message_on_stderr("port: 3306"))
            .with_env_var("MARIADB_ROOT_PASSWORD", "bookie_test")
            .with_env_var("MARIADB_DATABASE", "test")
            .with_cmd(["mariadbd"])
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
        let engine = Engine {
            id: "mysql",
            driver: &drivers_mysql::MysqlDriver,
            connection: super::super::guarded("mysql", connection),
        };
        assert_native_contract(&engine).await;
    }

    #[tokio::test]
    #[ignore = "requires docker"]
    async fn postgres_null_default_intents_survive_insert_and_edit() {
        let container = testcontainers_modules::postgres::Postgres::default()
            .with_tag("16-alpine")
            .start()
            .await
            .unwrap();
        let connection = drivers_postgres::PgDriver
            .connect(ConnectOptions {
                host: container.get_host().await.unwrap().to_string(),
                port: container.get_host_port_ipv4(5432).await.unwrap(),
                database: "postgres".into(),
                username: "postgres".into(),
                password: SecretString::from("postgres"),
                tls: TlsConfig::disabled(),
                ..Default::default()
            })
            .await
            .unwrap();
        let engine = Engine {
            id: "postgres",
            driver: &drivers_postgres::PgDriver,
            connection: super::super::guarded("postgres", connection),
        };
        assert_native_contract(&engine).await;
    }

    #[tokio::test]
    #[ignore = "requires docker"]
    async fn mysql_null_default_intents_survive_insert_and_edit() {
        let container = testcontainers_modules::mysql::Mysql::default()
            .with_tag("8.4.13")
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
        let engine = Engine {
            id: "mysql",
            driver: &drivers_mysql::MysqlDriver,
            connection: super::super::guarded("mysql", connection),
        };
        assert_native_contract(&engine).await;
    }
}
