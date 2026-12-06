#[derive(Clone, Copy)]
enum NativeText {
    Any,
    Same,
    Differs,
    Exact(&'static str),
}

#[derive(Clone, Copy)]
struct ExportCase {
    name: &'static str,
    kind: &'static str,
    expression: &'static str,
    pg_type: &'static str,
    json: &'static str,
    setup: &'static [(&'static str, &'static str)],
    replay_setup: &'static [(&'static str, &'static str)],
    driver_text: Option<&'static str>,
    driver_contains: &'static [&'static str],
    native_text: NativeText,
    element_send: Option<(&'static str, &'static [Option<&'static str>])>,
    markers: &'static [&'static str],
    absent: &'static [&'static str],
    sibling: Option<&'static str>,
    sql_replay: bool,
    string_modes: bool,
    csv_import: bool,
    schema: Option<&'static str>,
    prelude: &'static [&'static str],
}

const EXPORT_CASE: ExportCase = ExportCase {
    name: "",
    kind: "",
    expression: "",
    pg_type: "",
    json: "",
    setup: &[],
    replay_setup: &[],
    driver_text: None,
    driver_contains: &[],
    native_text: NativeText::Any,
    element_send: None,
    markers: &[],
    absent: &[],
    sibling: None,
    sql_replay: false,
    string_modes: false,
    csv_import: false,
    schema: None,
    prelude: &[],
};

const STRING_MODES: [[(&str, &str); 2]; 4] = [
    [
        ("standard_conforming_strings", "on"),
        ("backslash_quote", "safe_encoding"),
    ],
    [("standard_conforming_strings", "on"), ("backslash_quote", "off")],
    [("standard_conforming_strings", "off"), ("backslash_quote", "off")],
    [("standard_conforming_strings", "off"), ("backslash_quote", "on")],
];

const SQL_DMY: &[(&str, &str)] = &[("DateStyle", "SQL, DMY")];
const ISO_MDY: &[(&str, &str)] = &[("DateStyle", "ISO, MDY")];
const NEW_YORK: &[(&str, &str)] = &[("TimeZone", "America/New_York")];
const UTC: &[(&str, &str)] = &[("TimeZone", "UTC")];
const VERBOSE_INTERVALS: &[(&str, &str)] = &[("IntervalStyle", "postgres_verbose")];
const TSTZ_INSTANTS: &str = "ARRAY['2024-11-03 01:30:00.123456-04'::timestamptz, \
    '2024-11-03 01:30:00.123456-05'::timestamptz, '0001-01-01 12:34:56+00 BC'::timestamptz, \
    'infinity'::timestamptz, '-infinity'::timestamptz, NULL]";
const INTERVALS: &str = "ARRAY['1 year 2 mons 3 days 04:05:06.123456'::interval, \
    '-1 year +2 mons -3 days -04:05:06.654321'::interval, '0.000001 seconds'::interval, '00:00:00'::interval, NULL]";
const INTERVALS_JSON: &str = r#"["@ 1 year 2 mons 3 days 4 hours 5 mins 6.123456 secs","@ 10 mons 3 days 4 hours 5 mins 6.654321 secs ago","@ 0.000001 secs","@ 0",null]"#;

const EXPORT_CASES: &[ExportCase] = &[
    ExportCase {
        name: "text_markup",
        kind: "text[]",
        expression: r#"ARRAY['NULL', NULL, '', 'comma,value', E'quote"slash\\', '東京 😀', '</value><injected a="1">&']::text[]"#,
        pg_type: "text[]",
        json: r#"["NULL",null,"","comma,value","quote\"slash\\","東京 😀","</value><injected a=\"1\">&"]"#,
        native_text: NativeText::Same,
        markers: &[
            "&lt;/value&gt;&lt;injected",
            "NULL",
            "comma,value",
            "quote",
            "slash",
            "東京 😀",
        ],
        absent: &["</value><injected"],
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "uuid_values",
        kind: "uuid[]",
        expression: "ARRAY['550e8400-e29b-41d4-a716-446655440000'::uuid, '12345678-1234-5678-90ab-1234567890ab'::uuid, NULL]",
        pg_type: "uuid[]",
        json: r#"["550e8400-e29b-41d4-a716-446655440000","12345678-1234-5678-90ab-1234567890ab",null]"#,
        sibling: Some("ARRAY['00000000-0000-0000-0000-000000000001'::uuid]"),
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "date_bounds",
        kind: "date[]",
        expression: "ARRAY['0002-12-31 BC'::date, '10000-01-01'::date, 'infinity'::date, '-infinity'::date, NULL]",
        pg_type: "date[]",
        json: r#"["0002-12-31 BC","10000-01-01","infinity","-infinity",null]"#,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "date_sql_dmy",
        kind: "date[]",
        expression: "ARRAY['2024-12-31'::date, '2001-02-03'::date, '0002-12-31 BC'::date, 'infinity'::date, NULL]",
        pg_type: "date[]",
        json: r#"["2024-12-31","2001-02-03","0002-12-31 BC","infinity",null]"#,
        setup: SQL_DMY,
        replay_setup: ISO_MDY,
        driver_text: Some(r#"{"2024-12-31","2001-02-03","0002-12-31 BC","infinity",NULL}"#),
        native_text: NativeText::Differs,
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "date_csv_dmy",
        kind: "date[]",
        expression: "ARRAY['2024-12-31'::date, '0002-12-31 BC'::date, 'infinity'::date, NULL]::date[]",
        pg_type: "date[]",
        json: r#"["2024-12-31","0002-12-31 BC","infinity",null]"#,
        setup: SQL_DMY,
        replay_setup: ISO_MDY,
        sibling: Some("ARRAY['1999-01-01'::date]"),
        csv_import: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "timestamp_bounds",
        kind: "timestamp[]",
        expression: "ARRAY['0002-12-31 23:59:59.999999 BC'::timestamp, '10000-01-01 00:00:00'::timestamp, \
            '294276-12-31 23:59:59.999999'::timestamp, 'infinity'::timestamp, '-infinity'::timestamp, NULL]",
        pg_type: "timestamp without time zone[]",
        json: r#"["0002-12-31T23:59:59.999999 BC","10000-01-01T00:00:00","294276-12-31T23:59:59.999999","infinity","-infinity",null]"#,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "timestamp_sql_dmy",
        kind: "timestamp[]",
        expression: "ARRAY['2024-12-31 23:59:59.123456'::timestamp, '2001-02-03 04:05:06'::timestamp, \
            '0002-12-31 23:59:59 BC'::timestamp, '10000-01-01 00:00:00'::timestamp, 'infinity'::timestamp, \
            '-infinity'::timestamp, NULL]",
        pg_type: "timestamp without time zone[]",
        json: r#"["2024-12-31T23:59:59.123456","2001-02-03T04:05:06","0002-12-31T23:59:59 BC","10000-01-01T00:00:00","infinity","-infinity",null]"#,
        setup: SQL_DMY,
        replay_setup: ISO_MDY,
        driver_contains: &[
            "2024-12-31 23:59:59.123456",
            "0002-12-31 23:59:59 BC",
            "10000-01-01 00:00:00",
            "infinity",
            "-infinity",
        ],
        native_text: NativeText::Differs,
        sibling: Some("ARRAY['1999-01-01 00:00:00'::timestamp]"),
        sql_replay: true,
        csv_import: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "time_bounds",
        kind: "time[]",
        expression: "ARRAY['00:00:00'::time, '12:34:56.123456'::time, '23:59:59.999999'::time, '24:00:00'::time, NULL]",
        pg_type: "time without time zone[]",
        json: r#"["00:00:00","12:34:56.123456","23:59:59.999999","24:00:00",null]"#,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "timetz_offsets",
        kind: "timetz[]",
        expression: "ARRAY['00:00:00+15:59'::timetz, '23:59:59.999999-15:59'::timetz, \
            '12:34:56.123456+05:30'::timetz, '12:34:56.123456-05:30'::timetz, NULL]",
        pg_type: "time with time zone[]",
        json: r#"["00:00:00+15:59","23:59:59.999999-15:59","12:34:56.123456+05:30","12:34:56.123456-05:30",null]"#,
        setup: NEW_YORK,
        replay_setup: UTC,
        sibling: Some("ARRAY['01:02:03+00'::timetz]"),
        sql_replay: true,
        csv_import: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "boolean_values",
        kind: "bool[]",
        expression: "ARRAY[true, false, NULL, true, false]::boolean[]",
        pg_type: "boolean[]",
        json: "[true,false,null,true,false]",
        ..EXPORT_CASE
    },
    ExportCase {
        name: "int8_precision",
        kind: "int8[]",
        expression: "'[0:3]={-9223372036854775808,9007199254740993,9223372036854775807,NULL}'::int8[]",
        pg_type: "bigint[]",
        json: "[-9223372036854775808,9007199254740993,9223372036854775807,null]",
        ..EXPORT_CASE
    },
    ExportCase {
        name: "int2_bounds",
        kind: "int2[]",
        expression: "'[0:3]={-32768,0,32767,NULL}'::int2[]",
        pg_type: "smallint[]",
        json: "[-32768,0,32767,null]",
        ..EXPORT_CASE
    },
    ExportCase {
        name: "int4_bounds",
        kind: "int4[]",
        expression: "'[2:6]={-2147483648,-16777217,16777217,2147483647,NULL}'::int4[]",
        pg_type: "integer[]",
        json: "[-2147483648,-16777217,16777217,2147483647,null]",
        ..EXPORT_CASE
    },
    ExportCase {
        name: "numeric_exact",
        kind: "numeric[]",
        expression: "ARRAY[1234567890123456789012345678901234567890::numeric, \
            0.123456789012345678901234567891::numeric, 1.2300::numeric, \
            'NaN'::numeric, 'Infinity'::numeric, '-Infinity'::numeric, NULL]::numeric[]",
        pg_type: "numeric[]",
        json: r#"[1234567890123456789012345678901234567890,0.123456789012345678901234567891,1.2300,"NaN","Infinity","-Infinity",null]"#,
        driver_text: Some(
            r#"{"1234567890123456789012345678901234567890","0.123456789012345678901234567891","1.2300","NaN","Infinity","-Infinity",NULL}"#,
        ),
        native_text: NativeText::Exact(
            "{1234567890123456789012345678901234567890,0.123456789012345678901234567891,1.2300,NaN,Infinity,-Infinity,NULL}",
        ),
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "float8_bits",
        kind: "float8[]",
        expression: "ARRAY[1.0000000000000002::float8, '-0'::float8, '4.9406564584124654e-324'::float8, \
            'NaN'::float8, 'Infinity'::float8, '-Infinity'::float8, NULL]::float8[]",
        pg_type: "double precision[]",
        json: r#"[1.0000000000000002,-0,5e-324,"NaN","Infinity","-Infinity",null]"#,
        element_send: Some((
            "float8send",
            &[
                Some("3ff0000000000001"),
                Some("8000000000000000"),
                Some("0000000000000001"),
                Some("7ff8000000000000"),
                Some("7ff0000000000000"),
                Some("fff0000000000000"),
                None,
            ],
        )),
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "float4_bits",
        kind: "float4[]",
        expression: "ARRAY[0.1::float4, 1.0000001192092896::float4, '-0'::float4, '1.40129846e-45'::float4, \
            'NaN'::float4, 'Infinity'::float4, '-Infinity'::float4, NULL]::float4[]",
        pg_type: "real[]",
        json: r#"[0.1,1.0000001,-0,1e-45,"NaN","Infinity","-Infinity",null]"#,
        element_send: Some((
            "float4send",
            &[
                Some("3dcccccd"),
                Some("3f800001"),
                Some("80000000"),
                Some("00000001"),
                Some("7fc00000"),
                Some("7f800000"),
                Some("ff800000"),
                None,
            ],
        )),
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "timestamptz_instants",
        kind: "timestamptz[]",
        expression: TSTZ_INSTANTS,
        pg_type: "timestamp with time zone[]",
        json: r#"["2024-11-03T05:30:00.123456+00:00","2024-11-03T06:30:00.123456+00:00","0001-01-01T12:34:56+00:00 BC","infinity","-infinity",null]"#,
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "timestamptz_new_york_to_utc",
        kind: "timestamptz[]",
        expression: TSTZ_INSTANTS,
        pg_type: "timestamp with time zone[]",
        json: r#"["2024-11-03T01:30:00.123456-04:00","2024-11-03T01:30:00.123456-05:00","0001-01-01T07:38:54-04:56:02 BC","infinity","-infinity",null]"#,
        setup: NEW_YORK,
        replay_setup: UTC,
        driver_contains: &["+00:00"],
        native_text: NativeText::Differs,
        sibling: Some("ARRAY['1999-01-01 00:00:00+00'::timestamptz]"),
        csv_import: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "timestamptz_new_york_to_kathmandu",
        kind: "timestamptz[]",
        expression: TSTZ_INSTANTS,
        pg_type: "timestamp with time zone[]",
        json: r#"["2024-11-03T01:30:00.123456-04:00","2024-11-03T01:30:00.123456-05:00","0001-01-01T07:38:54-04:56:02 BC","infinity","-infinity",null]"#,
        setup: NEW_YORK,
        replay_setup: &[("TimeZone", "Asia/Kathmandu")],
        driver_contains: &["+00:00"],
        native_text: NativeText::Differs,
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "timestamptz_los_angeles_to_utc",
        kind: "timestamptz[]",
        expression: "ARRAY['2024-11-03 01:30:00-04', '2024-11-03 01:30:00-05', 'infinity', '-infinity', NULL]::timestamptz[]",
        pg_type: "timestamp with time zone[]",
        json: r#"["2024-11-02T22:30:00-07:00","2024-11-02T23:30:00-07:00","infinity","-infinity",null]"#,
        setup: &[("TimeZone", "America/Los_Angeles")],
        replay_setup: UTC,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "interval_verbose",
        kind: "interval[]",
        expression: INTERVALS,
        pg_type: "interval[]",
        json: INTERVALS_JSON,
        setup: VERBOSE_INTERVALS,
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "interval_verbose_to_iso",
        kind: "interval[]",
        expression: INTERVALS,
        pg_type: "interval[]",
        json: INTERVALS_JSON,
        setup: VERBOSE_INTERVALS,
        replay_setup: &[("IntervalStyle", "iso_8601")],
        sibling: Some("ARRAY['1 day'::interval]"),
        sql_replay: true,
        csv_import: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "markup_xml",
        kind: "xml[]",
        expression: "ARRAY[XMLPARSE(CONTENT '<a>one,two</a>'), \
            XMLPARSE(CONTENT '<b attr=\"quoted\">東京 &amp; 😀</b>'), NULL]::xml[]",
        pg_type: "xml[]",
        json: r#"["<a>one,two</a>","<b attr=\"quoted\">東京 &amp; 😀</b>",null]"#,
        native_text: NativeText::Same,
        markers: &["&lt;a&gt;one,two&lt;/a&gt;", "東京"],
        absent: &["<a>one,two</a>"],
        sql_replay: true,
        ..EXPORT_CASE
    },
    ExportCase {
        name: "pg_lsn_bounds",
        kind: "pg_lsn[]",
        expression: "'[0:4]={0/0,0/FFFFFFFF,1/0,FFFFFFFF/FFFFFFFF,NULL}'::pg_lsn[]",
        pg_type: "pg_lsn[]",
        json: r#"["0/0","0/FFFFFFFF","1/0","FFFFFFFF/FFFFFFFF",null]"#,
        driver_text: Some(r#"[0:4]={"0/0","0/FFFFFFFF","1/0","FFFFFFFF/FFFFFFFF",NULL}"#),
        native_text: NativeText::Exact("[0:4]={0/0,0/FFFFFFFF,1/0,FFFFFFFF/FFFFFFFF,NULL}"),
        ..EXPORT_CASE
    },
    ExportCase {
        name: "macaddr_octets",
        kind: "macaddr[]",
        expression: "'[0:2]={08:00:2b:01:02:03,NULL,AA:BB:CC:DD:EE:FF}'::macaddr[]",
        pg_type: "macaddr[]",
        json: r#"["08:00:2b:01:02:03",null,"aa:bb:cc:dd:ee:ff"]"#,
        driver_text: Some(r#"[0:2]={"08:00:2b:01:02:03",NULL,"aa:bb:cc:dd:ee:ff"}"#),
        native_text: NativeText::Exact("[0:2]={08:00:2b:01:02:03,NULL,aa:bb:cc:dd:ee:ff}"),
        ..EXPORT_CASE
    },
    ExportCase {
        name: "macaddr8_octets",
        kind: "macaddr8[]",
        expression: "'[0:2]={08:00:2b:01:02:03:04:05,NULL,AA:BB:CC:DD:EE:FF:00:11}'::macaddr8[]",
        pg_type: "macaddr8[]",
        json: r#"["08:00:2b:01:02:03:04:05",null,"aa:bb:cc:dd:ee:ff:00:11"]"#,
        driver_text: Some(r#"[0:2]={"08:00:2b:01:02:03:04:05",NULL,"aa:bb:cc:dd:ee:ff:00:11"}"#),
        native_text: NativeText::Exact("[0:2]={08:00:2b:01:02:03:04:05,NULL,aa:bb:cc:dd:ee:ff:00:11}"),
        ..EXPORT_CASE
    },
    ExportCase {
        name: "inet_bounds",
        kind: "inet[]",
        expression: "'[-1:2]={192.0.2.1/24,NULL,2001:db8::1/64,192.0.2.1}'::inet[]",
        pg_type: "inet[]",
        json: r#"["192.0.2.1/24",null,"2001:db8::1/64","192.0.2.1"]"#,
        driver_text: Some(r#"[-1:2]={"192.0.2.1/24",NULL,"2001:db8::1/64","192.0.2.1"}"#),
        native_text: NativeText::Exact("[-1:2]={192.0.2.1/24,NULL,2001:db8::1/64,192.0.2.1}"),
        ..EXPORT_CASE
    },
    ExportCase {
        name: "cidr_bounds",
        kind: "cidr[]",
        expression: "'[-1:2]={0.0.0.0/0,NULL,192.0.2.0/24,2001:db8::/32}'::cidr[]",
        pg_type: "cidr[]",
        json: r#"["0.0.0.0/0",null,"192.0.2.0/24","2001:db8::/32"]"#,
        driver_text: Some(r#"[-1:2]={"0.0.0.0/0",NULL,"192.0.2.0/24","2001:db8::/32"}"#),
        native_text: NativeText::Exact("[-1:2]={0.0.0.0/0,NULL,192.0.2.0/24,2001:db8::/32}"),
        ..EXPORT_CASE
    },
    ExportCase {
        name: "cidr_prefixes",
        kind: "cidr[]",
        expression: "'[0:3]={0.0.0.0/0,192.0.2.0/24,2001:db8::/32,2001:db8::1/128}'::cidr[]",
        pg_type: "cidr[]",
        json: r#"["0.0.0.0/0","192.0.2.0/24","2001:db8::/32","2001:db8::1/128"]"#,
        driver_text: Some(r#"[0:3]={"0.0.0.0/0","192.0.2.0/24","2001:db8::/32","2001:db8::1/128"}"#),
        native_text: NativeText::Exact("[0:3]={0.0.0.0/0,192.0.2.0/24,2001:db8::/32,2001:db8::1/128}"),
        ..EXPORT_CASE
    },
    ExportCase {
        name: "enum_labels",
        kind: "value_contract_file_enum[]",
        expression: "ARRAY['NULL'::value_contract_file_enum, ''::value_contract_file_enum, \
            ' leading'::value_contract_file_enum, 'trailing '::value_contract_file_enum, \
            '東京'::value_contract_file_enum, 'a,b'::value_contract_file_enum, 'a\"b'::value_contract_file_enum, \
            '<tag>&'::value_contract_file_enum, '=1+1'::value_contract_file_enum, \
            'slash\\path'::value_contract_file_enum, NULL]",
        pg_type: "value_contract_file_enum[]",
        json: r#"["NULL",""," leading","trailing ","東京","a,b","a\"b","<tag>&","=1+1","slash\\path",null]"#,
        markers: &["NULL"],
        sibling: Some("ARRAY['sibling'::value_contract_file_enum]"),
        sql_replay: true,
        string_modes: true,
        prelude: &["CREATE TYPE value_contract_file_enum AS ENUM \
            ('NULL', '', ' leading', 'trailing ', '東京', 'a,b', 'a\"b', '<tag>&', '=1+1', 'slash\\path', 'sibling')"],
        ..EXPORT_CASE
    },
    ExportCase {
        name: "enum_workbook_shapes",
        kind: "value_contract_enum_array_workbook_shapes.label[]",
        expression: r#"'[0:1][-4:1]={{"NULL",""," leading","trailing ","東京","a,b"},{"a\"b","<tag>&","=1+1","slash\\path",NULL,"sibling"}}'::value_contract_enum_array_workbook_shapes.label[]"#,
        pg_type: "value_contract_enum_array_workbook_shapes.label[]",
        json: r#"[["NULL",""," leading","trailing ","東京","a,b"],["a\"b","<tag>&","=1+1","slash\\path",null,"sibling"]]"#,
        sibling: Some("ARRAY['sibling'::value_contract_enum_array_workbook_shapes.label]"),
        sql_replay: true,
        schema: Some("value_contract_enum_array_workbook_shapes"),
        prelude: &[
            "CREATE SCHEMA value_contract_enum_array_workbook_shapes",
            "CREATE TYPE value_contract_enum_array_workbook_shapes.label AS ENUM \
             ('NULL', '', ' leading', 'trailing ', '東京', 'a,b', 'a\"b', '<tag>&', '=1+1', 'slash\\path', 'sibling')",
        ],
        ..EXPORT_CASE
    },
    ExportCase {
        name: "domain_enum_labels",
        kind: "domain_array_file_export.label_domain[]",
        expression: "ARRAY['NULL'::domain_array_file_export.label_domain, \
            ''::domain_array_file_export.label_domain, '東京'::domain_array_file_export.label_domain, \
            'a,b'::domain_array_file_export.label_domain, 'a\"b'::domain_array_file_export.label_domain, \
            '<tag>&'::domain_array_file_export.label_domain, '=1+1'::domain_array_file_export.label_domain, \
            NULL::domain_array_file_export.label_domain]",
        pg_type: "domain_array_file_export.label_domain[]",
        json: r#"["NULL","","東京","a,b","a\"b","<tag>&","=1+1",null]"#,
        markers: &["&lt;tag&gt;&amp;", "東京", "NULL"],
        absent: &["<tag>&"],
        sql_replay: true,
        schema: Some("domain_array_file_export"),
        prelude: &[
            "CREATE SCHEMA domain_array_file_export",
            "CREATE TYPE domain_array_file_export.label AS ENUM \
             ('NULL', '', '東京', 'a,b', 'a\"b', '<tag>&', '=1+1', 'sibling', 'forbidden')",
            "CREATE DOMAIN domain_array_file_export.label_domain \
             AS domain_array_file_export.label CHECK (VALUE <> 'forbidden')",
        ],
        ..EXPORT_CASE
    },
    ExportCase {
        name: "bytea_elements",
        kind: "bytea[]",
        expression: "ARRAY[decode('00ff275c', 'hex'), decode('', 'hex'), NULL::bytea]::bytea[]",
        pg_type: "bytea[]",
        json: r#"["\\x00ff275c","\\x",null]"#,
        native_text: NativeText::Same,
        element_send: Some(("byteasend", &[Some("00ff275c"), Some(""), None])),
        sql_replay: true,
        ..EXPORT_CASE
    },
];

fn fingerprint(source: &str) -> String {
    format!(
        "SELECT pg_typeof({source})::text, ({source})::text, array_to_json({source})::text, \
         encode(array_send({source}), 'hex')"
    )
}

async fn apply_settings(tx: &mut dyn bookie_core::Transaction, settings: &[(&str, &str)], case: &str) {
    for (name, value) in settings {
        tx.execute(&format!("SET LOCAL {name} = '{value}'")).await.unwrap();
        let current = tx.query(&format!("SELECT current_setting('{name}')")).await.unwrap();
        assert_eq!(current.rows[0][0], Value::Text((*value).into()), "{case}: {name}");
    }
}

async fn native_fingerprint(tx: &mut dyn bookie_core::Transaction, expression: &str) -> Vec<Value> {
    let result = tx.query(&fingerprint(&format!("({expression})"))).await.unwrap();
    result.rows[0].to_vec()
}

async fn table_fingerprints(tx: &mut dyn bookie_core::Transaction, table: &str) -> Vec<Vec<Value>> {
    tx.query(&format!("{} FROM {table}", fingerprint("value")))
        .await
        .unwrap()
        .rows
        .into_rows()
}

async fn assert_restored(
    tx: &mut dyn bookie_core::Transaction,
    case: &ExportCase,
    table: &str,
    sibling: Option<&[Value]>,
    expected: &[Value],
) {
    let expected = expected.to_vec();
    let rows = table_fingerprints(tx, table).await;
    assert_eq!(
        rows.len(),
        1 + usize::from(sibling.is_some()),
        "{}: {table}: {rows:?}",
        case.name
    );
    assert!(
        rows.contains(&expected),
        "{}: {table}: {rows:?} lacks {expected:?}",
        case.name
    );
    if let Some(sibling) = sibling {
        assert!(
            rows.iter().any(|row| row == sibling),
            "{}: {table} lost its sibling: {rows:?}",
            case.name
        );
    }
}

async fn insert_sibling(tx: &mut dyn bookie_core::Transaction, case: &ExportCase, table: &str) -> Option<Vec<Value>> {
    let sibling = case.sibling?;
    tx.execute(&format!("INSERT INTO {table} VALUES ({sibling})"))
        .await
        .unwrap();
    Some(table_fingerprints(tx, table).await.remove(0))
}

async fn assert_element_send(tx: &mut dyn bookie_core::Transaction, case: &ExportCase) {
    let Some((send, expected)) = case.element_send else {
        return;
    };
    let elements = tx
        .query(&format!(
            "SELECT encode({send}(item), 'hex') FROM unnest({}) WITH ORDINALITY AS element(item, ordinality) \
             ORDER BY ordinality",
            case.expression
        ))
        .await
        .unwrap();
    let actual = elements.rows.iter().map(|row| row[0].clone()).collect::<Vec<_>>();
    let expected = expected
        .iter()
        .map(|hex| hex.map_or(Value::Null, |hex| Value::Text(hex.into())))
        .collect::<Vec<_>>();
    assert_eq!(actual, expected, "{}: element wire", case.name);
}

async fn assert_driver_text(
    tx: &mut dyn bookie_core::Transaction,
    case: &ExportCase,
    result: &QueryResult,
) -> Vec<Value> {
    assert_array_value(case.kind, result);
    let Value::Text(text) = &result.rows[0][0] else {
        panic!("{}: array result must remain text: {:?}", case.name, result.rows[0][0]);
    };
    let native = native_fingerprint(tx, case.expression).await;
    assert_eq!(native[0], Value::Text(case.pg_type.into()), "{}: pg_typeof", case.name);
    assert_eq!(native[2], Value::Text(case.json.into()), "{}: array_to_json", case.name);
    if let Some(expected) = case.driver_text {
        assert_eq!(text, expected, "{}: driver text", case.name);
    }
    for marker in case.driver_contains {
        assert!(text.contains(marker), "{}: {text} lacks {marker}", case.name);
    }
    match case.native_text {
        NativeText::Any => {}
        NativeText::Same => assert_eq!(result.rows[0][0], native[1], "{}: native text", case.name),
        NativeText::Differs => assert_ne!(result.rows[0][0], native[1], "{}: native text", case.name),
        NativeText::Exact(expected) => assert_eq!(native[1], Value::Text(expected.into()), "{}", case.name),
    }
    assert_element_send(tx, case).await;
    native
}

async fn replay_sql_export(
    tx: &mut dyn bookie_core::Transaction,
    case: &ExportCase,
    table: &str,
    result: &QueryResult,
    directory: &std::path::Path,
) {
    let sibling = insert_sibling(tx, case, table).await;
    let expected = native_fingerprint(tx, case.expression).await;
    let path = directory.join(format!("{}.sql", case.name));
    let unqualified = table.rsplit('.').next().unwrap();
    let sql = crate::result_files::export_sql(result, &path, "postgres", case.schema, unqualified);
    if !case.string_modes {
        tx.execute(&sql).await.unwrap();
        assert_restored(tx, case, table, sibling.as_deref(), &expected).await;
        return;
    }
    for modes in &STRING_MODES {
        tx.execute("SAVEPOINT string_mode").await.unwrap();
        apply_settings(tx, modes, case.name).await;
        tx.execute(&sql).await.unwrap();
        assert_restored(tx, case, table, sibling.as_deref(), &expected).await;
        tx.execute("ROLLBACK TO SAVEPOINT string_mode").await.unwrap();
    }
}

async fn import_csv_export(
    connection: &dyn Connection,
    tx: &mut dyn bookie_core::Transaction,
    case: &ExportCase,
    table: &str,
    result: &QueryResult,
    directory: &std::path::Path,
) {
    let sibling = insert_sibling(tx, case, table).await;
    let expected = native_fingerprint(tx, case.expression).await;
    let path = directory.join(format!("{}.csv", case.name));
    let csv = crate::result_files::export_text(result, &path, bookie_core::export::ResultFormat::Csv);
    let unqualified = table.rsplit('.').next().unwrap();
    let schema = case.schema.unwrap_or("public");
    let columns = connection.fetch_columns(Some(schema), unqualified).await.unwrap();
    let plan = crate::result_files::csv_import_plan(csv.as_bytes(), &columns, "postgres", Some(schema), unqualified);
    tx.execute_params(&plan.statement, &plan.rows[0]).await.unwrap();
    assert_restored(tx, case, table, sibling.as_deref(), &expected).await;
}

async fn run_export_case(connection: &dyn Connection, case: &ExportCase, directory: &std::path::Path) -> QueryResult {
    let (name, kind) = (case.name, case.kind);
    for statement in case.prelude {
        connection.execute(statement).await.unwrap();
    }
    let prefix = case.schema.map(|schema| format!("{schema}.")).unwrap_or_default();
    let replay_table = format!("{prefix}{name}_replay");
    let import_table = format!("{prefix}{name}_import");
    for table in [&replay_table, &import_table] {
        connection
            .execute(&format!("CREATE TABLE {table} (value {kind})"))
            .await
            .unwrap();
    }
    let mut tx = connection.begin().await.unwrap();
    apply_settings(tx.as_mut(), case.setup, name).await;
    let result = tx.query(&format!("SELECT {} AS value", case.expression)).await.unwrap();
    let native = assert_driver_text(tx.as_mut(), case, &result).await;

    apply_settings(tx.as_mut(), case.replay_setup, name).await;
    let rebound = tx
        .query_params(&fingerprint(&format!("$1::text::{kind}")), &result.rows[0][..1])
        .await
        .unwrap();
    assert_eq!(
        rebound.rows[0],
        native_fingerprint(tx.as_mut(), case.expression).await,
        "{name}: rebind"
    );
    assert_eq!(rebound.rows[0][3], native[3], "{name}: wire after settings change");

    if case.sql_replay {
        replay_sql_export(tx.as_mut(), case, &replay_table, &result, directory).await;
    }
    if case.csv_import {
        import_csv_export(connection, tx.as_mut(), case, &import_table, &result, directory).await;
    }
    tx.rollback().await.unwrap();
    for table in [&replay_table, &import_table] {
        let count = connection
            .query(&format!("SELECT count(*)::bigint FROM {table}"))
            .await
            .unwrap();
        assert_eq!(count.rows[0][0], Value::Int(0), "{name}: {table} after rollback");
    }
    result
}

fn combined_result(cases: &[ExportCase], results: Vec<QueryResult>) -> QueryResult {
    let mut columns = Vec::new();
    let mut row = Vec::new();
    for (case, result) in cases.iter().zip(results) {
        let mut column = result.columns[0].clone();
        column.name = case.name.into();
        columns.push(column);
        row.push(result.rows[0][0].clone());
    }
    QueryResult {
        columns,
        rows: vec![row].into(),
        truncated: false,
    }
}

fn escape_markup(text: &str, apostrophe: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', apostrophe)
}

fn markdown_cell(text: &str) -> String {
    let quoted = serde_json::Value::String(text.into()).to_string();
    quoted
        .chars()
        .map(|character| match character {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            '|' => "\\|".into(),
            '\\' => "&#92;".into(),
            '`' => "&#96;".into(),
            '*' => "&#42;".into(),
            '_' => "&#95;".into(),
            '~' => "&#126;".into(),
            '[' => "&#91;".into(),
            ']' => "&#93;".into(),
            other => other.to_string(),
        })
        .collect()
}

fn xlsx_column(index: usize) -> String {
    let letter = |offset: usize| char::from(b'A' + u8::try_from(offset).unwrap());
    match index {
        0..26 => letter(index).to_string(),
        _ => format!("{}{}", letter(index / 26 - 1), letter(index % 26)),
    }
}

fn assert_markup_exports(result: &QueryResult, cases: &[ExportCase], directory: &std::path::Path) {
    use bookie_core::export::ResultFormat;
    let json: serde_json::Value = serde_json::from_str(&crate::result_files::export_text(
        result,
        &directory.join("all.json"),
        ResultFormat::Json,
    ))
    .unwrap();
    let csv = crate::result_files::export_text(result, &directory.join("all.csv"), ResultFormat::Csv);
    let mut csv = csv::Reader::from_reader(csv.as_bytes());
    let names = cases.iter().map(|case| case.name).collect::<Vec<_>>();
    assert_eq!(csv.headers().unwrap().iter().collect::<Vec<_>>(), names);
    let record = csv.records().next().unwrap().unwrap();
    let markup = [ResultFormat::Xml, ResultFormat::Html, ResultFormat::Markdown]
        .map(|format| crate::result_files::export_text(result, &directory.join(format!("all.{format:?}")), format));
    let xlsx = crate::result_files::export_xlsx(result, &directory.join("all.xlsx"));
    xlsx.assert_no_formula("combined");
    for (index, case) in cases.iter().enumerate() {
        let Value::Text(text) = &result.rows[0][index] else {
            panic!("{}: {:?}", case.name, result.rows[0][index]);
        };
        let name = case.name;
        assert_eq!(json[0][name], *text, "{name}: JSON export");
        assert_eq!(&record[index], text, "{name}: CSV export");
        let expected = [
            format!("<{name}>{}</{name}>", escape_markup(text, "&apos;")),
            format!("<td>{}</td>", escape_markup(text, "&#39;")),
            format!("| {} |", markdown_cell(text)),
        ];
        for ((output, expected), format) in markup.iter().zip(expected).zip(["xml", "html", "md"]) {
            assert!(
                output.contains(&expected),
                "{name}: {format} lacks {expected}: {output}"
            );
            for marker in case.markers {
                assert!(output.contains(marker), "{name}: {format} lacks {marker}");
            }
            for absent in case.absent {
                assert!(!output.contains(absent), "{name}: {format} contains raw {absent}");
            }
        }
        let cell = format!("{}2", xlsx_column(index));
        let shared = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        xlsx.assert_text_cell(&cell, &shared, name);
        for marker in case.markers {
            assert!(xlsx.strings.contains(marker), "{name}: XLSX lacks {marker}");
        }
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn value_contract_builtin_array_exports_preserve_values_under_session_settings() {
    let (_container, options) = crate::start_pg().await;
    let connection = crate::connect(options).await;
    let directory = tempfile::tempdir().unwrap();
    let mut results = Vec::new();
    for case in EXPORT_CASES {
        results.push(run_export_case(connection.as_ref(), case, directory.path()).await);
    }
    let combined = combined_result(EXPORT_CASES, results);
    assert_markup_exports(&combined, EXPORT_CASES, directory.path());
}
