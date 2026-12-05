#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::{CatalogObjectKind, ConnectOptions, Connection, DatabaseDriver, TlsConfig};
use drivers_postgres::PgDriver;
use testcontainers::ImageExt;
use testcontainers_modules::postgres::Postgres as PostgresImage;
use testcontainers_modules::testcontainers::runners::AsyncRunner;

const FIXTURE: &[&str] = &[
    "CREATE SCHEMA shop",
    "CREATE TYPE shop.mood AS ENUM ('happy', 'sad')",
    "CREATE DOMAIN shop.qty AS integer CHECK (VALUE >= 0)",
    "CREATE TABLE shop.parents (a int, b int, PRIMARY KEY (a, b))",
    "CREATE TABLE shop.orders (id int PRIMARY KEY, a int, b int, qty shop.qty, mood shop.mood, \
     FOREIGN KEY (a, b) REFERENCES shop.parents (a, b))",
    "CREATE UNIQUE INDEX orders_qty_idx ON shop.orders (qty, (id + 1))",
    "CREATE VIEW shop.orders_view AS SELECT id, qty FROM shop.orders",
];

#[tokio::test]
#[ignore = "requires docker"]
async fn bounded_table_listing_reports_only_actual_omissions() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let connection = PgDriver.connect(options(&host, port, "postgres")).await.unwrap();
    connection.execute("CREATE SCHEMA bounded_listing").await.unwrap();
    let control = bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(120));
    let initial = connection.list_tables_bounded_controlled(&control).await.unwrap();
    assert!(!initial.truncated);
    for start in (1..=bookie_core::CATALOG_OBJECT_LIMIT).step_by(100) {
        let end = (start + 99).min(bookie_core::CATALOG_OBJECT_LIMIT);
        let create = format!(
            "DO $$ BEGIN FOR i IN {start}..{end} LOOP EXECUTE format('CREATE TABLE bounded_listing.t_%s (id integer)', i); END LOOP; END $$"
        );
        connection.execute_controlled(&create, &control).await.unwrap();
    }
    let exact = connection.list_tables_bounded_controlled(&control).await.unwrap();
    assert_eq!(exact.items.len(), bookie_core::CATALOG_OBJECT_LIMIT);
    assert!(!exact.truncated);
    connection
        .execute("CREATE TABLE bounded_listing.t_10001 (id integer)")
        .await
        .unwrap();
    connection.execute("CREATE SCHEMA zz_after_catalog_cap").await.unwrap();
    connection
        .execute("CREATE TABLE zz_after_catalog_cap.visible (id integer)")
        .await
        .unwrap();
    let listing = connection.list_tables_bounded_controlled(&control).await.unwrap();
    assert_eq!(listing.items.len(), bookie_core::CATALOG_OBJECT_LIMIT);
    assert!(listing.truncated);
    assert!(
        listing
            .items
            .iter()
            .all(|table| table.schema.as_deref() != Some("zz_after_catalog_cap"))
    );
    let scoped = connection
        .list_tables_for_schema_bounded_controlled("zz_after_catalog_cap", &control)
        .await
        .unwrap();
    assert_eq!(scoped.items.len(), 1);
    assert!(!scoped.truncated);
    let filtered = connection
        .list_tables_excluding_bounded_controlled(&["bounded_listing".into()], &control)
        .await
        .unwrap();
    assert!(!filtered.truncated);
    assert!(
        filtered
            .items
            .iter()
            .all(|table| table.schema.as_deref() != Some("bounded_listing"))
    );

    connection
        .execute("CREATE TABLE bounded_listing.view_source (id integer)")
        .await
        .unwrap();
    for start in (1..=bookie_core::CATALOG_OBJECT_LIMIT).step_by(100) {
        let end = (start + 99).min(bookie_core::CATALOG_OBJECT_LIMIT);
        let create = format!(
            "DO $$ BEGIN FOR i IN {start}..{end} LOOP EXECUTE format('CREATE VIEW bounded_listing.v_%s AS SELECT id FROM bounded_listing.view_source', i); END LOOP; END $$"
        );
        connection.execute(&create).await.unwrap();
    }
    let exact_views = connection
        .list_views_excluding_bounded_controlled(&[], &control)
        .await
        .unwrap();
    assert_eq!(exact_views.items.len(), bookie_core::CATALOG_OBJECT_LIMIT);
    assert!(!exact_views.truncated);
    connection
        .execute("CREATE VIEW bounded_listing.v_10001 AS SELECT id FROM bounded_listing.view_source")
        .await
        .unwrap();
    let views = connection
        .list_views_excluding_bounded_controlled(&[], &control)
        .await
        .unwrap();
    assert_eq!(views.items.len(), bookie_core::CATALOG_OBJECT_LIMIT);
    assert!(views.truncated);
    let visible_views = connection
        .list_views_excluding_bounded_controlled(&["bounded_listing".into()], &control)
        .await
        .unwrap();
    assert!(!visible_views.truncated);
    assert!(visible_views.items.is_empty());
}

#[tokio::test]
#[ignore = "requires docker"]
async fn visible_citext_in_numeric_schema_keeps_text_input_semantics() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let admin = PgDriver.connect(options(&host, port, "postgres")).await.unwrap();
    admin.execute("CREATE DATABASE citext_path_probe").await.unwrap();
    let source = PgDriver
        .connect(options(&host, port, "citext_path_probe"))
        .await
        .unwrap();
    source.execute("CREATE SCHEMA numeric_schema").await.unwrap();
    source
        .execute("CREATE EXTENSION citext WITH SCHEMA numeric_schema")
        .await
        .unwrap();
    source
        .execute("CREATE TABLE public.source (value numeric_schema.citext)")
        .await
        .unwrap();
    admin
        .execute("ALTER DATABASE citext_path_probe SET search_path = numeric_schema, public")
        .await
        .unwrap();
    let visible = PgDriver
        .connect(options(&host, port, "citext_path_probe"))
        .await
        .unwrap();
    let columns = visible.fetch_columns(Some("public"), "source").await.unwrap();
    assert_eq!(
        bookie_app_services::value_input::parse_input_for_column("hello", Some(&columns[0])),
        Ok(bookie_core::Value::Text("hello".into()))
    );
    let imported = bookie_core::import::row_to_values(
        &["hello".to_owned()],
        &[Some(0)],
        &columns,
        &bookie_core::import::CsvImportOptions::default(),
        2,
    );
    assert_eq!(imported.unwrap(), vec![bookie_core::Value::Text("hello".into())]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn reconstructed_column_keeps_its_type_when_search_path_changes() {
    use bookie_core::Value;
    use bookie_core::sql_ddl::{DraftColumn, build_create_table};

    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let admin = PgDriver.connect(options(&host, port, "postgres")).await.unwrap();
    admin.execute("CREATE DATABASE type_path_probe").await.unwrap();
    let source = PgDriver.connect(options(&host, port, "type_path_probe")).await.unwrap();
    for sql in [
        "CREATE SCHEMA shadow",
        "CREATE DOMAIN shadow.text AS pg_catalog.text",
        "CREATE TYPE public.mood AS ENUM ('original')",
        "CREATE TYPE shadow.mood AS ENUM ('shadow')",
        "CREATE DOMAIN public.positive AS numeric(12,4) CHECK (VALUE > 0)",
        "CREATE DOMAIN shadow.positive AS text",
        "CREATE TYPE public.\"quoted type\" AS ENUM ('original')",
        "CREATE TABLE public.quoted_source (value public.\"quoted type\")",
        "CREATE TABLE public.interval_source (value interval day to second(3))",
        "CREATE TABLE public.source (value public.mood, moods public.mood[], amount public.positive, exact numeric(12,4), label pg_catalog.text, stamp timestamp(3) with time zone, names varchar(12)[], vec pg_catalog.int2vector)",
    ] {
        source.execute(sql).await.unwrap();
    }
    let columns = source.fetch_columns(Some("public"), "source").await.unwrap();
    let quoted = source.fetch_columns(Some("public"), "quoted_source").await.unwrap();
    let interval = source.fetch_columns(Some("public"), "interval_source").await.unwrap();
    let interval_drafts = interval.into_iter().map(DraftColumn::from_info).collect::<Vec<_>>();
    let interval_sql =
        build_create_table("postgres", Some("public"), "interval_copy", &interval_drafts, &[], &[]).unwrap();
    assert!(
        interval_sql[0].contains("interval day to second(3)"),
        "{interval_sql:?}"
    );
    source.execute(&interval_sql[0]).await.unwrap();
    let quoted_drafts = quoted.into_iter().map(DraftColumn::from_info).collect::<Vec<_>>();
    let mut batch = None;
    source
        .fetch_schema_table_metadata_controlled(
            &[bookie_core::TableInfo {
                schema: Some("public".into()),
                name: "source".into(),
            }],
            false,
            &bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(10)),
            &mut |_, metadata| {
                batch = Some(metadata.unwrap().0);
                true
            },
        )
        .await
        .unwrap();
    let batch = batch.unwrap();
    assert_eq!(
        batch
            .iter()
            .map(|c| (&c.data_type, &c.ddl_data_type))
            .collect::<Vec<_>>(),
        columns
            .iter()
            .map(|c| (&c.data_type, &c.ddl_data_type))
            .collect::<Vec<_>>()
    );
    let drafts = columns.into_iter().map(DraftColumn::from_info).collect::<Vec<_>>();
    admin
        .execute("ALTER DATABASE type_path_probe SET search_path = shadow, pg_catalog, public")
        .await
        .unwrap();
    let target = PgDriver.connect(options(&host, port, "type_path_probe")).await.unwrap();
    for sql in build_create_table("postgres", Some("public"), "quoted_copy", &quoted_drafts, &[], &[]).unwrap() {
        target.execute(&sql).await.unwrap();
    }
    let quoted = target.query("SELECT t.typname::text FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid = a.attrelid JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace JOIN pg_catalog.pg_type t ON t.oid = a.atttypid WHERE n.nspname = 'public' AND c.relname = 'quoted_copy' AND a.attname = 'value'").await.unwrap();
    assert_eq!(quoted.rows, vec![vec![Value::Text("quoted type".into())]]);
    for sql in build_create_table("postgres", Some("public"), "copy", &drafts, &[], &[]).unwrap() {
        target.execute(&sql).await.unwrap();
    }
    let result = target.query("SELECT a.attname::pg_catalog.text, n.nspname::pg_catalog.text, t.typname::pg_catalog.text, a.atttypmod::bigint FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid = a.attrelid JOIN pg_catalog.pg_namespace r ON r.oid = c.relnamespace JOIN pg_catalog.pg_type t ON t.oid = a.atttypid JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace WHERE r.nspname = 'public' AND c.relname = 'copy' AND a.attname IN ('value', 'moods', 'amount', 'exact', 'label', 'stamp', 'names', 'vec') ORDER BY a.attnum").await.unwrap();
    assert_eq!(
        result.rows,
        vec![
            vec![
                Value::Text("value".into()),
                Value::Text("public".into()),
                Value::Text("mood".into()),
                Value::Int(-1)
            ],
            vec![
                Value::Text("moods".into()),
                Value::Text("public".into()),
                Value::Text("_mood".into()),
                Value::Int(-1)
            ],
            vec![
                Value::Text("amount".into()),
                Value::Text("public".into()),
                Value::Text("positive".into()),
                Value::Int(-1)
            ],
            vec![
                Value::Text("exact".into()),
                Value::Text("pg_catalog".into()),
                Value::Text("numeric".into()),
                Value::Int(786440)
            ],
            vec![
                Value::Text("label".into()),
                Value::Text("pg_catalog".into()),
                Value::Text("text".into()),
                Value::Int(-1)
            ],
            vec![
                Value::Text("stamp".into()),
                Value::Text("pg_catalog".into()),
                Value::Text("timestamptz".into()),
                Value::Int(3)
            ],
            vec![
                Value::Text("names".into()),
                Value::Text("pg_catalog".into()),
                Value::Text("_varchar".into()),
                Value::Int(16)
            ],
            vec![
                Value::Text("vec".into()),
                Value::Text("pg_catalog".into()),
                Value::Text("int2vector".into()),
                Value::Int(-1)
            ],
        ]
    );
}

const SHADOW: &[&str] = &[
    "CREATE SCHEMA shadow",
    "CREATE TABLE shadow.pg_collation (collname name, collencoding int)",
    "CREATE TABLE shadow.pg_database (datname name)",
    "CREATE FUNCTION shadow.pg_encoding_to_char(int) RETURNS name LANGUAGE sql AS $$ SELECT 'SHADOW'::name $$",
    "CREATE FUNCTION shadow.current_database() RETURNS name LANGUAGE sql AS $$ SELECT 'shadow'::name $$",
    "CREATE FUNCTION shadow.has_database_privilege(name, text) RETURNS boolean LANGUAGE sql AS $$ SELECT false $$",
    "CREATE FUNCTION shadow.unnest(anyarray) RETURNS SETOF anyelement LANGUAGE sql AS $$ SELECT NULL::int2 WHERE false $$",
    "CREATE FUNCTION shadow.string_step(text, text, text) RETURNS text LANGUAGE sql AS $$ SELECT 'SHADOW' $$",
    "CREATE AGGREGATE shadow.string_agg(text, text) (SFUNC = shadow.string_step, STYPE = text)",
];

const SHADOW_ARRAY_AGG: &[&str] = &[
    "CREATE FUNCTION shadow.array_step(anyarray, anynonarray) RETURNS anyarray LANGUAGE sql AS $$ SELECT $1 $$",
    "CREATE AGGREGATE shadow.array_agg(anynonarray) (SFUNC = shadow.array_step, STYPE = anyarray)",
];

const FOREIGN_KEY_FACTS: [usize; 2] = [7, 8];

fn options(host: &str, port: u16, database: &str) -> ConnectOptions {
    ConnectOptions {
        host: host.into(),
        port,
        database: database.into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: TlsConfig::disabled(),
        ..Default::default()
    }
}

async fn fingerprint(connection: &dyn Connection) -> Vec<String> {
    let mut facts = Vec::new();
    facts.push(format!("{:?}", connection.list_collations().await));
    facts.push(format!("{:?}", connection.list_databases().await));
    for kind in [
        CatalogObjectKind::Grant,
        CatalogObjectKind::Routine,
        CatalogObjectKind::Extension,
    ] {
        let listed = connection.list_objects(kind, Some("shop")).await;
        facts.push(format!("{listed:?}"));
    }
    facts.push(format!("{:?}", connection.fetch_columns(Some("shop"), "orders").await));
    facts.push(format!("{:?}", connection.fetch_indexes(Some("shop"), "orders").await));
    facts.push(format!(
        "{:?}",
        connection.fetch_foreign_keys(Some("shop"), "orders").await
    ));
    facts.push(format!(
        "{:?}",
        connection.fetch_inbound_foreign_keys(Some("shop"), "parents").await
    ));
    facts.push(format!(
        "{:?}",
        connection.fetch_view_editability(Some("shop"), "orders_view").await
    ));
    let queried = connection
        .query("SELECT id, qty, mood FROM shop.orders")
        .await
        .map(|result| format!("{:?}", result.columns));
    facts.push(format!("{queried:?}"));
    facts
}

async fn fingerprint_foreign_keys(connection: &dyn Connection) -> Vec<String> {
    vec![
        format!("{:?}", connection.fetch_foreign_keys(Some("shop"), "orders").await),
        format!(
            "{:?}",
            connection.fetch_inbound_foreign_keys(Some("shop"), "parents").await
        ),
    ]
}

async fn search_path(connection: &dyn Connection) -> String {
    format!("{:?}", connection.query("SHOW search_path").await.unwrap().rows)
}

#[tokio::test]
#[ignore = "requires docker"]
async fn catalog_queries_ignore_objects_that_shadow_catalog_names_on_the_search_path() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let admin = PgDriver.connect(options(&host, port, "postgres")).await.unwrap();
    admin.execute("CREATE DATABASE shadow_probe").await.unwrap();
    let probe = PgDriver.connect(options(&host, port, "shadow_probe")).await.unwrap();
    for statement in FIXTURE {
        probe.execute(statement).await.expect(statement);
    }
    let baseline = fingerprint(probe.as_ref()).await;
    assert!(
        baseline.iter().all(|fact| !fact.contains("SHADOW")),
        "the baseline has no shadow objects: {baseline:?}"
    );

    for statement in SHADOW {
        probe.execute(statement).await.expect(statement);
    }
    admin
        .execute("ALTER DATABASE shadow_probe SET search_path = shadow, pg_catalog")
        .await
        .unwrap();
    let shadowed = PgDriver.connect(options(&host, port, "shadow_probe")).await.unwrap();
    let path_before = search_path(shadowed.as_ref()).await;
    assert!(path_before.contains("shadow, pg_catalog"), "{path_before}");

    let under_shadow = fingerprint(shadowed.as_ref()).await;

    for (index, (shadowed_fact, base_fact)) in under_shadow.iter().zip(&baseline).enumerate() {
        assert_eq!(shadowed_fact, base_fact, "fact {index}");
    }
    assert_eq!(search_path(shadowed.as_ref()).await, path_before);

    for statement in SHADOW_ARRAY_AGG {
        probe.execute(statement).await.expect(statement);
    }
    let with_aggregate = fingerprint_foreign_keys(shadowed.as_ref()).await;
    for (position, index) in FOREIGN_KEY_FACTS.into_iter().enumerate() {
        assert_eq!(with_aggregate[position], baseline[index], "foreign key fact {index}");
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn sqlx_type_resolution_ignores_a_shadowed_array_agg() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let options = options(
        &container.get_host().await.unwrap().to_string(),
        container.get_host_port_ipv4(5432).await.unwrap(),
        "postgres",
    );
    let setup = PgDriver.connect(options.clone()).await.unwrap();
    setup.execute("CREATE SCHEMA shadow").await.unwrap();
    setup.execute("CREATE SCHEMA shop").await.unwrap();
    setup
        .execute(
            "CREATE FUNCTION shadow.to_regtype(pg_catalog.text) RETURNS pg_catalog.regtype \
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'shadow type lookup invoked'; END $$",
        )
        .await
        .unwrap();
    setup
        .execute("CREATE TYPE shop.mood AS ENUM ('happy', 'sad')")
        .await
        .unwrap();
    setup
        .execute("CREATE TABLE shop.records (id integer PRIMARY KEY)")
        .await
        .unwrap();
    setup.execute("INSERT INTO shop.records VALUES (1)").await.unwrap();
    setup
        .execute(
            "CREATE FUNCTION shadow.array_step(text, anynonarray) RETURNS text \
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'shadow aggregate invoked'; END $$",
        )
        .await
        .unwrap();
    setup
        .execute(
            "CREATE AGGREGATE shadow.array_agg(anynonarray) \
             (SFUNC = shadow.array_step, STYPE = text)",
        )
        .await
        .unwrap();
    setup
        .execute("ALTER ROLE postgres SET search_path TO shadow, pg_catalog")
        .await
        .unwrap();
    drop(setup);

    let connection = PgDriver.connect(options).await.unwrap();
    let path_before = search_path(connection.as_ref()).await;

    let type_result = connection.query("SELECT 'happy'::shop.mood").await.unwrap();

    assert_eq!(type_result.rows[0][0], bookie_core::Value::Text("happy".into()));
    let column_result = connection.query("SELECT id FROM shop.records").await.unwrap();
    assert_eq!(column_result.rows[0][0], bookie_core::Value::Int(1));
    assert_eq!(search_path(connection.as_ref()).await, path_before);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn sqlx_column_resolution_ignores_a_shadowed_array_agg() {
    let container = PostgresImage::default().with_tag("16-alpine").start().await.unwrap();
    let options = options(
        &container.get_host().await.unwrap().to_string(),
        container.get_host_port_ipv4(5432).await.unwrap(),
        "postgres",
    );
    let setup = PgDriver.connect(options.clone()).await.unwrap();
    setup.execute("CREATE SCHEMA shadow").await.unwrap();
    setup.execute("CREATE SCHEMA shop").await.unwrap();
    setup
        .execute("CREATE TABLE shop.records (id integer PRIMARY KEY)")
        .await
        .unwrap();
    setup.execute("INSERT INTO shop.records VALUES (1)").await.unwrap();
    setup
        .execute(
            "CREATE FUNCTION shadow.array_step(text, anynonarray) RETURNS text \
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'shadow aggregate invoked'; END $$",
        )
        .await
        .unwrap();
    setup
        .execute("CREATE AGGREGATE shadow.array_agg(anynonarray) (SFUNC = shadow.array_step, STYPE = text)")
        .await
        .unwrap();
    setup
        .execute("ALTER ROLE postgres SET search_path TO shadow, pg_catalog")
        .await
        .unwrap();
    drop(setup);

    let connection = PgDriver.connect(options).await.unwrap();
    let path_before = search_path(connection.as_ref()).await;
    let result = connection.query("SELECT id FROM shop.records").await.unwrap();

    assert_eq!(result.rows[0][0], bookie_core::Value::Int(1));
    assert_eq!(search_path(connection.as_ref()).await, path_before);
}
