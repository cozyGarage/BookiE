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

#[tokio::test]
async fn an_attached_database_does_not_lend_its_views_or_macros() {
    let connection = DuckdbDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    for sql in [
        "ATTACH ':memory:' AS other",
        "CREATE MACRO other.main.foreign_macro(x) AS x + 1",
        "CREATE VIEW other.main.foreign_view AS SELECT 1 AS one",
    ] {
        connection.execute(sql).await.unwrap();
    }

    let listed = connection.list_objects(CatalogObjectKind::Routine, None).await.unwrap();
    assert!(listed.iter().all(|object| object.name != "foreign_macro"), "{listed:?}");
    let routine = RoutineRef {
        schema: "main".into(),
        name: "foreign_macro".into(),
        identity_arguments: None,
    };
    assert_eq!(
        connection.routine_definition(&routine).await.unwrap(),
        RoutineLookup::NotFound
    );
    assert_eq!(
        connection.view_definition(Some("main"), "foreign_view").await.unwrap(),
        None
    );
}
