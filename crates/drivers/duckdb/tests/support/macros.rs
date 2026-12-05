use bookie_core::{CatalogObjectKind, ConnectOptions, DatabaseDriver, RoutineLookup, RoutineRef};
use drivers_duckdb::DuckdbDriver;

#[tokio::test]
async fn macros_are_listed_as_routines_and_show_their_definition() {
    assert_eq!(DuckdbDriver.catalog_object_kinds(), [CatalogObjectKind::Routine]);
    let connection = DuckdbDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    for sql in [
        "CREATE MACRO add_tax(amount) AS amount * 1.2",
        "CREATE MACRO \"odd macro\"(n) AS TABLE SELECT n AS value",
    ] {
        connection.execute(sql).await.unwrap();
    }

    let listed = connection.list_objects(CatalogObjectKind::Routine, None).await.unwrap();
    let names: Vec<(&str, Option<&str>, Option<&str>)> = listed
        .iter()
        .map(|object| (object.name.as_str(), object.schema.as_deref(), object.detail.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("add_tax", Some("main"), Some("macro")),
            ("odd macro", Some("main"), Some("table macro"))
        ]
    );

    let routine = |name: &str| RoutineRef {
        schema: "main".into(),
        name: name.into(),
        identity_arguments: None,
    };
    let RoutineLookup::Found(scalar) = connection.routine_definition(&routine("add_tax")).await.unwrap() else {
        panic!("add_tax is found");
    };
    assert_eq!(scalar.kind, "macro");
    assert!(
        scalar
            .definition
            .starts_with("CREATE MACRO \"main\".\"add_tax\"(amount) AS ")
            && scalar.definition.contains("1.2"),
        "{}",
        scalar.definition
    );
    let RoutineLookup::Found(table) = connection.routine_definition(&routine("odd macro")).await.unwrap() else {
        panic!("a quoted table macro is found");
    };
    assert!(table.definition.contains(") AS TABLE "), "{}", table.definition);
    assert_eq!(
        connection.routine_definition(&routine("missing")).await.unwrap(),
        RoutineLookup::NotFound
    );
    assert!(connection.list_objects(CatalogObjectKind::Trigger, None).await.is_err());
}
