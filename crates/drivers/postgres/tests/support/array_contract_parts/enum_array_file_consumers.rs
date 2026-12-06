#[tokio::test]
#[ignore = "requires docker"]
async fn value_contract_custom_enum_array_csv_import_preserves_labels_and_siblings() {
    let (_container, options) = crate::start_pg().await;
    let connection = crate::connect(options).await;
    connection
        .execute("CREATE SCHEMA value_contract_enum_array_import")
        .await
        .unwrap();
    connection
        .execute(
            "CREATE TYPE value_contract_enum_array_import.label AS ENUM \
             ('NULL', '', '東京', 'a,b', 'a\"b', '<tag>&', 'sibling')",
        )
        .await
        .unwrap();
    connection
        .execute(
            "CREATE TABLE value_contract_enum_array_import.target \
             (id integer PRIMARY KEY, labels value_contract_enum_array_import.label[])",
        )
        .await
        .unwrap();
    connection
        .execute(
            "INSERT INTO value_contract_enum_array_import.target VALUES \
             (1, ARRAY['sibling'::value_contract_enum_array_import.label])",
        )
        .await
        .unwrap();
    let sibling_wire = connection
        .query(
            "SELECT encode(array_send(labels), 'hex') \
             FROM value_contract_enum_array_import.target WHERE id = 1",
        )
        .await
        .unwrap()
        .rows[0][0]
        .clone();

    let source = connection
        .query(
            "SELECT 3 AS id, ARRAY[\
                'NULL'::value_contract_enum_array_import.label, \
                ''::value_contract_enum_array_import.label, \
                '東京'::value_contract_enum_array_import.label, \
                'a,b'::value_contract_enum_array_import.label, \
                'a\"b'::value_contract_enum_array_import.label, \
                '<tag>&'::value_contract_enum_array_import.label, \
                NULL::value_contract_enum_array_import.label\
            ] AS labels",
        )
        .await
        .unwrap();
    let native = connection
        .query(
            "SELECT pg_typeof(labels)::text, labels::text, array_to_json(labels)::text, \
                    encode(array_send(labels), 'hex') \
             FROM (SELECT ARRAY[\
                'NULL'::value_contract_enum_array_import.label, \
                ''::value_contract_enum_array_import.label, \
                '東京'::value_contract_enum_array_import.label, \
                'a,b'::value_contract_enum_array_import.label, \
                'a\"b'::value_contract_enum_array_import.label, \
                '<tag>&'::value_contract_enum_array_import.label, \
                NULL::value_contract_enum_array_import.label\
             ] AS labels) AS source",
        )
        .await
        .unwrap();
    assert_eq!(
        native.rows[0][0],
        Value::Text("value_contract_enum_array_import.label[]".into())
    );
    let csv_options = bookie_core::export::CsvOptions::default();
    let csv = bookie_core::export::render_csv(&source.columns, &source.rows, &csv_options);
    let import_options = bookie_core::import::CsvImportOptions::default();
    let sheet = bookie_core::import::read_csv(csv.as_bytes(), &import_options, None).unwrap();
    let columns = connection
        .fetch_columns(Some("value_contract_enum_array_import"), "target")
        .await
        .unwrap();
    assert_eq!(columns[1].data_type, "value_contract_enum_array_import.label[]");
    assert_eq!(
        columns[1].enum_type,
        Some(bookie_core::QualifiedTypeName {
            schema: "value_contract_enum_array_import".into(),
            name: "label".into(),
        })
    );
    let mapping = [Some(0), Some(1)];
    let plan = bookie_core::import::build_insert_plan(
        &bookie_core::import::ImportTarget {
            driver_id: "postgres",

            capabilities: bookie_core::DriverCapabilities::default(),
            schema: Some("value_contract_enum_array_import"),
            table: "target",
            columns: &columns,
            mapping: &mapping,
        },
        &sheet,
        &import_options,
    )
    .unwrap();
    assert_eq!(
        plan.statement,
        "INSERT INTO \"value_contract_enum_array_import\".\"target\" \
         (\"id\", \"labels\") VALUES ($1, $2::text::\"value_contract_enum_array_import\".\"label\"[])"
    );
    connection.execute_params(&plan.statement, &plan.rows[0]).await.unwrap();

    let restored = connection
        .query(
            "SELECT id, pg_typeof(labels)::text, labels::text, array_to_json(labels)::text, \
                    encode(array_send(labels), 'hex') \
             FROM value_contract_enum_array_import.target ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(restored.rows.len(), 2);
    assert_eq!(
        restored.rows[0],
        vec![
            Value::Int(1),
            Value::Text("value_contract_enum_array_import.label[]".into()),
            Value::Text("{sibling}".into()),
            Value::Text("[\"sibling\"]".into()),
            sibling_wire,
        ]
    );
    assert_eq!(
        restored.rows[1],
        vec![
            Value::Int(3),
            native.rows[0][0].clone(),
            native.rows[0][1].clone(),
            native.rows[0][2].clone(),
            native.rows[0][3].clone(),
        ]
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn value_contract_custom_enum_array_csv_import_preserves_nulls_and_shape() {
    let (_container, options) = crate::start_pg().await;
    let connection = crate::connect(options).await;
    connection
        .execute("CREATE SCHEMA value_contract_enum_array_shape")
        .await
        .unwrap();
    connection
        .execute("CREATE TYPE value_contract_enum_array_shape.label AS ENUM ('NULL', '', '東京', 'sibling')")
        .await
        .unwrap();
    connection
        .execute(
            "CREATE TABLE value_contract_enum_array_shape.target \
             (id integer PRIMARY KEY, labels value_contract_enum_array_shape.label[])",
        )
        .await
        .unwrap();
    connection
        .execute(
            "INSERT INTO value_contract_enum_array_shape.target VALUES \
             (99, ARRAY['sibling'::value_contract_enum_array_shape.label])",
        )
        .await
        .unwrap();
    let sibling_wire = connection
        .query(
            "SELECT encode(array_send(labels), 'hex') \
             FROM value_contract_enum_array_shape.target WHERE id = 99",
        )
        .await
        .unwrap()
        .rows[0][0]
        .clone();

    let source = connection
        .query(
            "SELECT 1 AS id, NULL::value_contract_enum_array_shape.label[] AS labels \
             UNION ALL SELECT 2, ARRAY[]::value_contract_enum_array_shape.label[] \
             UNION ALL SELECT 3, ARRAY[NULL::value_contract_enum_array_shape.label] \
             UNION ALL SELECT 4, '[0:3]={\"NULL\",NULL,\"\",東京}'::value_contract_enum_array_shape.label[] \
             UNION ALL SELECT 5, ARRAY[\
                 ['NULL'::value_contract_enum_array_shape.label, NULL::value_contract_enum_array_shape.label], \
                 [''::value_contract_enum_array_shape.label, '東京'::value_contract_enum_array_shape.label]\
             ]::value_contract_enum_array_shape.label[] \
             ORDER BY id",
        )
        .await
        .unwrap();
    let native = connection
        .query(
            "SELECT id, pg_typeof(labels)::text, array_dims(labels), \
                    array_to_json(labels)::text, encode(array_send(labels), 'hex') \
             FROM (\
                 SELECT 1 AS id, NULL::value_contract_enum_array_shape.label[] AS labels \
                 UNION ALL SELECT 2, ARRAY[]::value_contract_enum_array_shape.label[] \
                 UNION ALL SELECT 3, ARRAY[NULL::value_contract_enum_array_shape.label] \
                 UNION ALL SELECT 4, '[0:3]={\"NULL\",NULL,\"\",東京}'::value_contract_enum_array_shape.label[] \
                 UNION ALL SELECT 5, ARRAY[\
                     ['NULL'::value_contract_enum_array_shape.label, NULL::value_contract_enum_array_shape.label], \
                     [''::value_contract_enum_array_shape.label, '東京'::value_contract_enum_array_shape.label]\
                 ]::value_contract_enum_array_shape.label[]\
             ) AS source ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(source.rows.len(), 5);
    assert_eq!(native.rows.len(), 5);
    assert_eq!(native.rows[0][2], Value::Null);
    assert_eq!(native.rows[1][2], Value::Null);
    assert_eq!(native.rows[0][3], Value::Null);
    assert_eq!(native.rows[1][3], Value::Text("[]".into()));
    assert_ne!(native.rows[0][4], native.rows[1][4]);
    assert_eq!(native.rows[2][3], Value::Text("[null]".into()));
    assert_eq!(native.rows[3][2], Value::Text("[0:3]".into()));
    assert_eq!(native.rows[4][2], Value::Text("[1:2][1:2]".into()));

    let csv_options = bookie_core::export::CsvOptions::default();
    let csv = bookie_core::export::render_csv(&source.columns, &source.rows, &csv_options);
    let import_options = bookie_core::import::CsvImportOptions::default();
    let sheet = bookie_core::import::read_csv(csv.as_bytes(), &import_options, None).unwrap();
    let columns = connection
        .fetch_columns(Some("value_contract_enum_array_shape"), "target")
        .await
        .unwrap();
    let mapping = [Some(0), Some(1)];
    let plan = bookie_core::import::build_insert_plan(
        &bookie_core::import::ImportTarget {
            driver_id: "postgres",

            capabilities: bookie_core::DriverCapabilities::default(),
            schema: Some("value_contract_enum_array_shape"),
            table: "target",
            columns: &columns,
            mapping: &mapping,
        },
        &sheet,
        &import_options,
    )
    .unwrap();
    assert_eq!(plan.rows.len(), 5);
    for row in &plan.rows {
        connection.execute_params(&plan.statement, row).await.unwrap();
    }

    let restored = connection
        .query(
            "SELECT id, pg_typeof(labels)::text, array_dims(labels), \
                    array_to_json(labels)::text, encode(array_send(labels), 'hex') \
             FROM value_contract_enum_array_shape.target ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(restored.rows.len(), 6);
    assert_eq!(restored.rows.iter().take(5).collect::<Vec<_>>(), native.rows.iter().collect::<Vec<_>>());
    assert_eq!(restored.rows[5][0], Value::Int(99));
    assert_eq!(restored.rows[5][3], Value::Text("[\"sibling\"]".into()));
    assert_eq!(restored.rows[5][4], sibling_wire);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn value_contract_custom_enum_array_csv_import_uses_target_type_under_shadowed_search_path() {
    let (_container, options) = crate::start_pg().await;
    let connection = crate::connect(options).await;
    connection.execute("CREATE SCHEMA enum_array_shadow_a").await.unwrap();
    connection.execute("CREATE SCHEMA enum_array_shadow_b").await.unwrap();
    connection
        .execute("CREATE TYPE enum_array_shadow_a.label AS ENUM ('ready')")
        .await
        .unwrap();
    connection
        .execute("CREATE TYPE enum_array_shadow_b.label AS ENUM ('ready', 'paused')")
        .await
        .unwrap();
    connection
        .execute(
            "CREATE TABLE enum_array_shadow_b.target \
             (id integer PRIMARY KEY, labels enum_array_shadow_b.label[])",
        )
        .await
        .unwrap();
    connection
        .execute(
            "INSERT INTO enum_array_shadow_b.target VALUES \
             (2, ARRAY['ready'::enum_array_shadow_b.label])",
        )
        .await
        .unwrap();

    let source = connection
        .query("SELECT 1 AS id, ARRAY['paused'::enum_array_shadow_b.label] AS labels")
        .await
        .unwrap();
    let csv = bookie_core::export::render_csv(
        &source.columns,
        &source.rows,
        &bookie_core::export::CsvOptions::default(),
    );
    let import_options = bookie_core::import::CsvImportOptions::default();
    let sheet = bookie_core::import::read_csv(csv.as_bytes(), &import_options, None).unwrap();
    let columns = connection
        .fetch_columns(Some("enum_array_shadow_b"), "target")
        .await
        .unwrap();
    assert_eq!(
        columns[1].enum_type,
        Some(bookie_core::QualifiedTypeName {
            schema: "enum_array_shadow_b".into(),
            name: "label".into(),
        })
    );
    let mapping = [Some(0), Some(1)];
    let plan = bookie_core::import::build_insert_plan(
        &bookie_core::import::ImportTarget {
            driver_id: "postgres",

            capabilities: bookie_core::DriverCapabilities::default(),
            schema: Some("enum_array_shadow_b"),
            table: "target",
            columns: &columns,
            mapping: &mapping,
        },
        &sheet,
        &import_options,
    )
    .unwrap();
    assert!(plan.statement.contains("$2::text::\"enum_array_shadow_b\".\"label\"[]"));

    let mut transaction = connection.begin().await.unwrap();
    transaction
        .execute("SET LOCAL search_path TO enum_array_shadow_a, public")
        .await
        .unwrap();
    assert_eq!(
        transaction.query("SELECT current_schema()::text").await.unwrap().rows,
        vec![vec![Value::Text("enum_array_shadow_a".into())]]
    );
    transaction
        .execute_params(&plan.statement, &plan.rows[0])
        .await
        .unwrap();
    let target = transaction
        .query(
            "SELECT id, pg_typeof(labels)::text, labels::text, array_to_json(labels)::text, \
                    encode(array_send(labels), 'hex') \
             FROM enum_array_shadow_b.target ORDER BY id",
        )
        .await
        .unwrap();
    assert_eq!(target.rows.len(), 2);
    assert_eq!(target.rows[0][0], Value::Int(1));
    assert_eq!(target.rows[0][1], Value::Text("enum_array_shadow_b.label[]".into()));
    assert_eq!(target.rows[0][2], Value::Text("{paused}".into()));
    assert_eq!(target.rows[0][3], Value::Text("[\"paused\"]".into()));
    assert_eq!(target.rows[1][0], Value::Int(2));
    assert_eq!(target.rows[1][2], Value::Text("{ready}".into()));
    transaction.commit().await.unwrap();
}
