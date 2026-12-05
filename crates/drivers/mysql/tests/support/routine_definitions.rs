use super::{connect, start_mariadb, start_mysql};
use bookie_core::{CatalogObjectKind, ConnectOptions, RoutineLookup, RoutineRef};
use secrecy::ExposeSecret;
use sqlx::Connection as _;

async fn create_over_text_protocol(opts: &ConnectOptions, sql: &str) {
    let options = sqlx::mysql::MySqlConnectOptions::new()
        .host(&opts.host)
        .port(opts.port)
        .database(&opts.database)
        .username(&opts.username)
        .password(opts.password.expose_secret())
        .ssl_mode(sqlx::mysql::MySqlSslMode::Disabled);
    let mut raw = sqlx::MySqlConnection::connect_with(&options).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(&mut raw)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires docker"]
async fn mysql_lists_routines_and_shows_their_definitions() {
    let (_container, opts) = start_mysql().await;
    assert_routines(opts).await;
}

#[tokio::test]
#[ignore = "requires docker"]
async fn mariadb_lists_routines_and_shows_their_definitions() {
    let (_container, opts) = start_mariadb().await;
    assert_routines(opts).await;
}

async fn assert_routines(opts: ConnectOptions) {
    let schema = opts.database.clone();
    let schema = schema.as_str();
    for sql in [
        "CREATE FUNCTION add_tax(amount DECIMAL(10,2)) RETURNS DECIMAL(10,2) DETERMINISTIC RETURN amount * 1.2",
        "CREATE PROCEDURE `odd``name`() SELECT 1",
        "CREATE FUNCTION twin() RETURNS INT DETERMINISTIC RETURN 1",
        "CREATE PROCEDURE twin() SELECT 2",
    ] {
        create_over_text_protocol(&opts, sql).await;
    }
    let conn = connect(opts).await;
    let listed = conn.list_objects(CatalogObjectKind::Routine, None).await.unwrap();
    let names: Vec<(String, Option<String>)> = listed
        .iter()
        .map(|object| (object.name.clone(), object.detail.clone()))
        .collect();
    assert!(
        names.contains(&("add_tax".into(), Some("function".into()))),
        "{names:?}"
    );
    assert!(
        names.contains(&("odd`name".into(), Some("procedure".into()))),
        "{names:?}"
    );
    assert!(listed.iter().all(|object| object.schema.as_deref() == Some(schema)));

    let lookup = |name: &str| RoutineRef {
        schema: schema.into(),
        name: name.into(),
        identity_arguments: None,
    };
    let RoutineLookup::Found(found) = conn.routine_definition(&lookup("add_tax")).await.unwrap() else {
        panic!("add_tax is found");
    };
    assert_eq!(found.kind, "function");
    assert!(
        found.definition.contains("CREATE") && found.definition.contains("amount * 1.2"),
        "{}",
        found.definition
    );
    assert!(!found.truncated);
    let RoutineLookup::Found(odd) = conn.routine_definition(&lookup("odd`name")).await.unwrap() else {
        panic!("a quoted procedure name is found");
    };
    assert_eq!(odd.kind, "procedure");
    assert!(matches!(
        conn.routine_definition(&lookup("twin")).await.unwrap(),
        RoutineLookup::Ambiguous { signatures } if signatures.len() == 2
    ));
    assert_eq!(
        conn.routine_definition(&lookup("missing")).await.unwrap(),
        RoutineLookup::NotFound
    );
}
