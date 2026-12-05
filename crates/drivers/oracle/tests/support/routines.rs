use bookie_core::{CatalogObjectKind, DatabaseDriver, RoutineLookup, RoutineRef};

use super::{OracleDriver, PASSWORD, connected, seed, start_oracle};

#[tokio::test]
#[ignore = "requires docker"]
async fn routines_are_listed_and_show_their_source() {
    let (_container, port) = start_oracle().await;
    seed(port).await;
    tokio::task::spawn_blocking(move || {
        let config = oracledb::Config::default()
            .set_credentials("system", PASSWORD)
            .set_connect_string(&format!("127.0.0.1:{port}/FREEPDB1"))
            .unwrap();
        let admin = oracledb::connect(config).unwrap();
        for statement in [
            "create function bookie_it.add_tax(amount number) return number is begin return amount * 1.2; end;",
            "create procedure bookie_it.\"Touch Items\" is begin null; end;",
        ] {
            admin.execute(statement, &[]).unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(OracleDriver.catalog_object_kinds(), [CatalogObjectKind::Routine]);
    let connection = connected(port).await;

    let listed = connection
        .list_objects(CatalogObjectKind::Routine, Some("BOOKIE_IT"))
        .await
        .unwrap();
    let names: Vec<(&str, Option<&str>)> = listed
        .iter()
        .map(|object| (object.name.as_str(), object.detail.as_deref()))
        .collect();
    assert_eq!(
        names,
        [("ADD_TAX", Some("function")), ("Touch Items", Some("procedure"))]
    );

    let routine = |name: &str| RoutineRef {
        schema: "BOOKIE_IT".into(),
        name: name.into(),
        identity_arguments: None,
    };
    let RoutineLookup::Found(found) = connection.routine_definition(&routine("ADD_TAX")).await.unwrap() else {
        panic!("ADD_TAX is found");
    };
    assert_eq!(found.kind, "function");
    assert!(
        found.definition.starts_with("CREATE OR REPLACE ") && found.definition.contains("amount * 1.2"),
        "{}",
        found.definition
    );
    assert!(!found.truncated);
    assert!(matches!(
        connection.routine_definition(&routine("Touch Items")).await.unwrap(),
        RoutineLookup::Found(_)
    ));
    assert_eq!(
        connection.routine_definition(&routine("MISSING")).await.unwrap(),
        RoutineLookup::NotFound
    );
    assert!(connection.list_objects(CatalogObjectKind::Trigger, None).await.is_err());
}
