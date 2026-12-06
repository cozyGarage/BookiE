#[derive(Clone, Copy)]
struct GridEditCase {
    name: &'static str,
    kind: &'static str,
    before: &'static str,
    sibling: &'static str,
    edit: &'static str,
    expected: &'static str,
    update_cast: Option<&'static str>,
    bind: bool,
    invalid: Option<(&'static str, Option<&'static str>)>,
}

const GRID_EDIT: GridEditCase = GridEditCase {
    name: "",
    kind: "",
    before: "",
    sibling: "",
    edit: "",
    expected: "",
    update_cast: None,
    bind: false,
    invalid: None,
};

const GRID_EDITS: &[GridEditCase] = &[
    GridEditCase {
        name: "int4",
        kind: "integer[]",
        before: "ARRAY[1,2]",
        sibling: "ARRAY[9]",
        edit: "{3,NULL,5}",
        expected: "ARRAY[3,NULL,5]::integer[]",
        ..GRID_EDIT
    },
    GridEditCase {
        name: "text",
        kind: "text[]",
        before: "ARRAY['before']::text[]",
        sibling: "ARRAY['keep']::text[]",
        edit: r#"{"plain",NULL,"quote \" slash \\, comma"}"#,
        expected: r#"ARRAY['plain', NULL, 'quote " slash \, comma']::text[]"#,
        ..GRID_EDIT
    },
    GridEditCase {
        name: "name",
        kind: "name[]",
        before: "ARRAY['before']::name[]",
        sibling: "ARRAY['keep']::name[]",
        edit: r#"{"",NULL,"NULL","a,b","a\"b","slash\\path","東京"}"#,
        expected: r#"ARRAY[''::name, NULL, 'NULL'::name, 'a,b'::name, 'a"b'::name, 'slash\path'::name, '東京'::name]::name[]"#,
        update_cast: Some("$1::text::pg_catalog.name[]"),
        ..GRID_EDIT
    },
    GridEditCase {
        name: "xml",
        kind: "xml[]",
        before: "ARRAY[XMLPARSE(CONTENT '<old/>')]",
        sibling: "ARRAY[XMLPARSE(CONTENT '<keep/>')]",
        edit: r#"{"<a>one,two</a>","<b attr=\"quoted\">東京 &amp; 😀</b>",NULL}"#,
        expected: "ARRAY[XMLPARSE(CONTENT '<a>one,two</a>'), \
            XMLPARSE(CONTENT '<b attr=\"quoted\">東京 &amp; 😀</b>'), NULL]::xml[]",
        update_cast: Some("$1::text::pg_catalog.xml[]"),
        invalid: Some((r#"{"<broken>"}"#, Some("2200N"))),
        ..GRID_EDIT
    },
    GridEditCase {
        name: "oid",
        kind: "oid[]",
        before: "ARRAY[1::oid]",
        sibling: "ARRAY[7::oid]",
        edit: "{0,4294967295,NULL}",
        expected: "ARRAY[0::oid, 4294967295::oid, NULL]::oid[]",
        update_cast: Some("$1::text::pg_catalog.oid[]"),
        ..GRID_EDIT
    },
    GridEditCase {
        name: "bool",
        kind: "boolean[]",
        before: "ARRAY[true]::boolean[]",
        sibling: "ARRAY[false]::boolean[]",
        edit: "{true,false,NULL}",
        expected: "ARRAY[true,false,NULL]::boolean[]",
        ..GRID_EDIT
    },
    GridEditCase {
        name: "bytea",
        kind: "bytea[]",
        before: "ARRAY[decode('01','hex')]",
        sibling: "ARRAY[decode('1234','hex')]",
        edit: r#"{"\\x00ff","\\x5c5c","",NULL}"#,
        expected: "ARRAY[decode('00ff','hex'),decode('5c5c','hex'),decode('','hex'),NULL]::bytea[]",
        ..GRID_EDIT
    },
    GridEditCase {
        name: "uuid",
        kind: "uuid[]",
        before: "ARRAY['00000000-0000-0000-0000-000000000001'::uuid]",
        sibling: "ARRAY['00000000-0000-0000-0000-000000000002'::uuid]",
        edit: "{550e8400-e29b-41d4-a716-446655440000,6ba7b810-9dad-11d1-80b4-00c04fd430c8,NULL}",
        expected: "ARRAY['550e8400-e29b-41d4-a716-446655440000'::uuid,'6ba7b810-9dad-11d1-80b4-00c04fd430c8'::uuid,NULL]::uuid[]",
        ..GRID_EDIT
    },
    GridEditCase {
        name: "timestamptz",
        kind: "timestamptz[]",
        before: "ARRAY['2000-01-01 00:00:00+00'::timestamptz]",
        sibling: "ARRAY['2001-01-01 00:00:00+00'::timestamptz]",
        edit: r#"{"2026-09-30 12:34:56.123456+05:30","1999-12-31 23:59:59.000001-07:00",NULL}"#,
        expected: "ARRAY['2026-09-30 12:34:56.123456+05:30'::timestamptz,\
            '1999-12-31 23:59:59.000001-07:00'::timestamptz,NULL]::timestamptz[]",
        ..GRID_EDIT
    },
    GridEditCase {
        name: "numeric",
        kind: "numeric[]",
        before: "ARRAY[0]::numeric[]",
        sibling: "ARRAY[7]::numeric[]",
        edit: "{1234567890123456789012345678901234567890.12345678901234567890,1.2300,NaN,Infinity,-Infinity,NULL}",
        expected: "ARRAY['1234567890123456789012345678901234567890.12345678901234567890'::numeric, \
            '1.2300'::numeric, 'NaN', 'Infinity', '-Infinity', NULL]::numeric[]",
        ..GRID_EDIT
    },
    GridEditCase {
        name: "pg_lsn",
        kind: "pg_lsn[]",
        before: "ARRAY['1/1'::pg_lsn]",
        sibling: "ARRAY['2/2'::pg_lsn]",
        edit: r#"[0:4]={"0/0","0/FFFFFFFF","1/0","FFFFFFFF/FFFFFFFF",NULL}"#,
        expected: "'[0:4]={0/0,0/FFFFFFFF,1/0,FFFFFFFF/FFFFFFFF,NULL}'::pg_lsn[]",
        bind: true,
        invalid: Some(("{0/1,not-an-lsn}", None)),
        ..GRID_EDIT
    },
    GridEditCase {
        name: "macaddr",
        kind: "macaddr[]",
        before: "ARRAY['00:00:00:00:00:01'::macaddr]",
        sibling: "ARRAY['00:00:00:00:00:02'::macaddr]",
        edit: r#"[0:2]={"08:00:2b:01:02:03",NULL,"aa:bb:cc:dd:ee:ff"}"#,
        expected: "'[0:2]={08:00:2b:01:02:03,NULL,AA:BB:CC:DD:EE:FF}'::macaddr[]",
        bind: true,
        invalid: Some(("{08:00:2b:01:02:0g}", None)),
        ..GRID_EDIT
    },
    GridEditCase {
        name: "macaddr8",
        kind: "macaddr8[]",
        before: "ARRAY['00:00:00:00:00:00:00:01'::macaddr8]",
        sibling: "ARRAY['00:00:00:00:00:00:00:02'::macaddr8]",
        edit: r#"[0:2]={"08:00:2b:01:02:03:04:05",NULL,"aa:bb:cc:dd:ee:ff:00:11"}"#,
        expected: "'[0:2]={08:00:2b:01:02:03:04:05,NULL,AA:BB:CC:DD:EE:FF:00:11}'::macaddr8[]",
        bind: true,
        invalid: Some(("{08:00:2b:01:02:03:04:0g}", None)),
        ..GRID_EDIT
    },
    GridEditCase {
        name: "inet",
        kind: "inet[]",
        before: "ARRAY['192.0.2.1/24'::inet]",
        sibling: "ARRAY['192.0.2.2/24'::inet]",
        edit: r#"[-1:2]={"192.0.2.1/24",NULL,"2001:db8::1/64","192.0.2.1"}"#,
        expected: "'[-1:2]={192.0.2.1/24,NULL,2001:db8::1/64,192.0.2.1}'::inet[]",
        bind: true,
        invalid: Some(("{192.0.2.1/33}", None)),
        ..GRID_EDIT
    },
    GridEditCase {
        name: "cidr",
        kind: "cidr[]",
        before: "ARRAY['192.0.2.0/24'::cidr]",
        sibling: "ARRAY['192.0.2.0/25'::cidr]",
        edit: r#"[0:3]={"0.0.0.0/0","192.0.2.0/24","2001:db8::/32","2001:db8::1/128"}"#,
        expected: "'[0:3]={0.0.0.0/0,192.0.2.0/24,2001:db8::/32,2001:db8::1/128}'::cidr[]",
        bind: true,
        invalid: Some(("{192.0.2.1/24}", None)),
        ..GRID_EDIT
    },
];

async fn grid_row(connection: &dyn Connection, table: &str, id: i64) -> Vec<Value> {
    connection
        .query(&format!(
            "SELECT pg_typeof(value)::text, value::text, encode(array_send(value), 'hex'), sibling \
             FROM {table} WHERE id = {id}"
        ))
        .await
        .unwrap()
        .rows[0]
        .to_vec()
}

async fn reset_grid_row(connection: &dyn Connection, case: &GridEditCase, table: &str) {
    connection
        .execute(&format!("UPDATE {table} SET value = {} WHERE id = 1", case.before))
        .await
        .unwrap();
}

async fn assert_grid_edit_case(connection: &dyn Connection, case: &GridEditCase) {
    let (name, table) = (case.name, format!("{}_array_grid_edit", case.name));
    connection
        .execute(&format!(
            "CREATE TABLE {table} (id integer PRIMARY KEY, value {}, sibling text NOT NULL)",
            case.kind
        ))
        .await
        .unwrap();
    connection
        .execute(&format!(
            "INSERT INTO {table} VALUES (1, {}, 'target sibling'), (2, {}, 'sibling row')",
            case.before, case.sibling
        ))
        .await
        .unwrap();
    let sibling = grid_row(connection, &table, 2).await;
    let expected = connection
        .query(&format!(
            "SELECT pg_typeof(expected)::text, expected::text, encode(array_send(expected), 'hex'), 'target sibling' \
             FROM (SELECT {} AS expected) source",
            case.expected
        ))
        .await
        .unwrap()
        .rows[0]
        .to_vec();

    let mut browsed = connection
        .query(&format!("SELECT * FROM {table} ORDER BY id"))
        .await
        .unwrap()
        .columns;
    browsed[0].primary_key = true;
    let mut catalog = connection.fetch_columns(None, &table).await.unwrap();
    catalog[0].primary_key = true;
    for (source, columns) in [("browse", browsed), ("catalog", catalog)] {
        reset_grid_row(connection, case, &table).await;
        let (sql, params) = bookie_core::sql_dialect::build_keyed_update(
            "postgres",
            None,
            &table,
            &columns,
            &[(1, Value::Text(case.edit.into()))],
            &[Value::Int(1)],
        )
        .unwrap();
        if let Some(cast) = case.update_cast {
            assert!(sql.contains(cast), "{name}: {sql}");
        }
        assert_eq!(
            connection.execute_in_transaction(&[(sql, params)]).await.unwrap(),
            vec![1],
            "{name}: {source}"
        );
        assert_eq!(
            grid_row(connection, &table, 1).await,
            expected,
            "{name}: {source} keyed edit"
        );
        assert_eq!(
            grid_row(connection, &table, 2).await,
            sibling,
            "{name}: {source} sibling"
        );
    }
    if case.bind {
        reset_grid_row(connection, case, &table).await;
        connection
            .execute_params(
                &format!("UPDATE {table} SET value = $1 WHERE id = $2"),
                &[Value::Text(case.edit.into()), Value::Int(1)],
            )
            .await
            .unwrap_or_else(|error| panic!("{name}: assignment context must infer the array type: {error:?}"));
        assert_eq!(grid_row(connection, &table, 1).await, expected, "{name}: bound edit");
    }
    let Some((invalid, sqlstate)) = case.invalid else {
        return;
    };
    let error = connection
        .execute_params(
            &format!("UPDATE {table} SET value = $1 WHERE id = $2"),
            &[Value::Text(invalid.into()), Value::Int(1)],
        )
        .await
        .expect_err(name);
    if let Some(sqlstate) = sqlstate {
        assert!(
            matches!(&error, bookie_core::DriverError::Query { sqlstate: Some(code), .. } if code == sqlstate),
            "{name}: expected SQLSTATE {sqlstate}, got {error:?}"
        );
    }
    assert_eq!(
        grid_row(connection, &table, 1).await,
        expected,
        "{name}: row after refused edit"
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn value_contract_array_grid_edit_preserves_array_elements() {
    let (_container, options) = crate::start_pg().await;
    let connection = crate::connect(options).await;
    for case in GRID_EDITS {
        assert_grid_edit_case(connection.as_ref(), case).await;
    }
}
