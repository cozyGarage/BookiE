use bookie_app_services::statement_plan::{script_statements, statement_at_cursor};
use bookie_core::{ConnectOptions, DatabaseDriver, TlsConfig, Value};
use secrecy::SecretString;
use testcontainers::ImageExt;
use testcontainers_modules::testcontainers::runners::AsyncRunner;

#[tokio::test]
#[ignore = "requires docker"]
async fn mysql_double_dash_run_all_and_cursor_match_server_results() {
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
    let sql = "SELECT 5--2; SELECT 1";
    let plan = script_statements(sql, "mysql").unwrap();
    assert_eq!(plan.statements, ["SELECT 5--2", "SELECT 1"]);
    for (index, expected) in [7, 1].into_iter().enumerate() {
        let statement = &plan.statements[index];
        let cursor = sql.find(statement).unwrap();
        assert_eq!(
            statement_at_cursor(sql, "mysql", cursor).as_deref(),
            Some(statement.as_str())
        );
        let result = connection.query(statement).await.unwrap();
        assert_eq!(result.rows, vec![vec![Value::Int(expected)]]);
    }
}
