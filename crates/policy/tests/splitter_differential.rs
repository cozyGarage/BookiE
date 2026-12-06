#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ops::Range;

use bookie_core::sql_lex::split_statements;
use bookie_core::sql_syntax::SqlGrammar;
use bookie_core::sql_syntax::script::{LexicalSettings, ScriptPlan, ScriptTokenKind};
use proptest::prelude::*;

const DRIVERS: [&str; 6] = ["postgres", "mysql", "sqlite", "mssql", "clickhouse", "duckdb"];

fn grammar(driver: &str) -> SqlGrammar {
    match driver {
        "postgres" | "duckdb" => SqlGrammar::PostgreSql,
        "mysql" => SqlGrammar::MySql,
        "sqlite" => SqlGrammar::Sqlite,
        "mssql" => SqlGrammar::MsSql,
        "clickhouse" => SqlGrammar::ClickHouse,
        _ => panic!("no grammar for {driver}"),
    }
}

fn plan(sql: &str, driver: &str) -> ScriptPlan {
    let grammar = grammar(driver);
    ScriptPlan::build(sql, grammar, LexicalSettings::default_for(grammar))
}

fn legacy_statements(sql: &str, driver: &str) -> Vec<String> {
    split_statements(sql, driver)
}

fn legacy_cuts(sql: &str, driver: &str) -> Vec<usize> {
    let mut covered = vec![false; sql.len()];
    let mut cursor = 0;
    for statement in split_statements(sql, driver) {
        let start = cursor + sql[cursor..].find(statement.as_str()).unwrap();
        cursor = start + statement.len();
        covered[start..cursor].fill(true);
    }
    sql.match_indices(';')
        .map(|(at, _)| at)
        .filter(|at| !covered[*at])
        .collect()
}

fn candidate_ranges(plan: &ScriptPlan, driver: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for statement in plan.statements() {
        if grammar(driver) != SqlGrammar::MsSql {
            ranges.push(statement.range.clone());
            continue;
        }
        let mut start = statement.range.start;
        for token in plan.tokens(statement.range.clone()) {
            if token.kind == ScriptTokenKind::Semicolon {
                ranges.push(start..token.range.start);
                start = token.range.end;
            }
        }
        ranges.push(start..statement.range.end);
    }
    ranges
}

fn candidate_statements(sql: &str, driver: &str) -> Vec<String> {
    let plan = plan(sql, driver);
    candidate_ranges(&plan, driver)
        .into_iter()
        .map(|range| sql[range].trim().to_string())
        .filter(|statement| !statement.is_empty())
        .collect()
}

fn candidate_cuts(sql: &str, driver: &str) -> Vec<usize> {
    let plan = plan(sql, driver);
    let ranges = candidate_ranges(&plan, driver);
    plan.tokens(0..sql.len())
        .filter(|token| matches!(token.kind, ScriptTokenKind::Semicolon | ScriptTokenKind::Directive))
        .map(|token| token.range.start)
        .filter(|at| !ranges.iter().any(|range| range.start <= *at && *at < range.end))
        .collect()
}

fn agree(sql: &str, driver: &str) -> Result<(), String> {
    let (old, new) = (legacy_cuts(sql, driver), candidate_cuts(sql, driver));
    if old == new {
        return Ok(());
    }
    Err(format!(
        "{driver} {sql:?}: legacy {:?} candidate {:?}",
        legacy_statements(sql, driver),
        candidate_statements(sql, driver)
    ))
}

fn shared_pieces() -> Vec<&'static str> {
    vec![
        "'", "\"", "--", "-- ", ";", "\n", "\r\n", " ", "x", "1", "SELECT", "é", "\\", "'a;b'", "\"a;b\"", "/* ; */",
        "-- ;\n", "''", "\"\"",
    ]
}

fn pieces_agreeing_for(driver: &str) -> Vec<&'static str> {
    let mut pieces = shared_pieces();
    pieces.extend(match driver {
        "postgres" => vec!["/*", "*/", " $$ ", " $a$ ", "E'", "e'", " x$a ", "/* /* */ */"],
        "mysql" => vec!["/*", "*/", "#", "# ;\n", "`", "`a;b`", "$x"],
        "sqlite" => vec!["/*", "*/", "$x"],
        "mssql" => vec!["/*", "*/", "[", "]", "[a;b]", "]]", "/* /* */ */"],
        "clickhouse" => vec!["`", "`a;b`"],
        _ => vec![],
    });
    pieces
}

fn script_for(driver: &'static str) -> impl Strategy<Value = (String, &'static str)> {
    prop::collection::vec(prop::sample::select(pieces_agreeing_for(driver)), 0..24)
        .prop_map(move |pieces| (pieces.concat(), driver))
}

fn any_script() -> impl Strategy<Value = (String, &'static str)> {
    prop::sample::select(DRIVERS.to_vec()).prop_flat_map(script_for)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn both_splitters_agree_on_quotes_comments_and_semicolons((sql, driver) in any_script()) {
        prop_assert!(agree(&sql, driver).is_ok(), "{}", agree(&sql, driver).unwrap_err());
    }
}

#[test]
fn both_splitters_agree_on_the_existing_fixtures() {
    let fixtures = [
        ("postgres", "SELECT 1; SELECT 2"),
        ("postgres", "INSERT INTO t VALUES ('a;b'); SELECT 1"),
        ("postgres", "SELECT \"col;name\" FROM t; SELECT 2"),
        ("postgres", "SELECT 1 -- comment ; here\n; SELECT 2"),
        ("postgres", "SELECT 1 /* hi ; bye */; SELECT 2"),
        ("postgres", "SELECT 1; SELECT 'open; SELECT 2"),
        ("postgres", "SELECT 1; SELECT \"open; SELECT 2"),
        ("postgres", "SELECT 1; /* open ; SELECT 2"),
        ("postgres", "SELECT /* a /* b */ ; */ 1; SELECT 2"),
        ("postgres", "DO $a$ x; $b$ y $b$ ; $a$; SELECT 1"),
        (
            "postgres",
            "CREATE FUNCTION f() RETURNS int AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql",
        ),
        (
            "postgres",
            "CREATE FUNCTION f() AS $body$ SELECT 1; SELECT 2; $body$ LANGUAGE sql; SELECT 3",
        ),
        ("postgres", "SELECT my$a$b FROM t; SELECT 2"),
        ("postgres", "SELECT E'a\\';b'; SELECT 2"),
        ("postgres", "SELECT '\\'; SELECT 2"),
        ("postgres", "SELECT 1 WHERE 'a' LIKE'\\'; SELECT 2"),
        ("postgres", "SELECT 1 AS typE'x'; SELECT 2"),
        ("postgres", "SELECT a$$ FROM t; SELECT 2"),
        ("postgres", "SELECT 5--2; SELECT 1"),
        ("postgres", "SELECT 1 # a ; b"),
        ("postgres", "COPY t TO STDOUT; SELECT 1; COPY (SELECT 1) TO STDOUT"),
        (
            "postgres",
            "SELECT 1 /* outer /* inner */ ; outer */; DELETE FROM protected_items",
        ),
        ("mysql", "SELECT 'a;b'; DELETE FROM protected_items"),
        ("mysql", "SELECT 1 /* outer /* inner */ ; SELECT 2"),
        ("mysql", "SELECT 'a\\';b'; SELECT 2"),
        ("mysql", "SELECT `a``;b`; SELECT 2"),
        ("mysql", "SELECT $tag$; SELECT 2"),
        ("mysql", "SELECT 5--2; SELECT 1"),
        ("mysql", "SELECT 1 # note ; here\n; SELECT 2"),
        ("mysql", "SELECT `col;name` FROM t; SELECT 2"),
        ("mysql", "COPY t FROM STDIN; SELECT 1"),
        (
            "mysql",
            "BEGIN; UPDATE t SET a = 1; COMMIT; CREATE TABLE event (id int); BEGIN; SELECT 1",
        ),
        ("mssql", "SELECT [a]];b]; SELECT 2"),
        ("mssql", "SELECT [col;name] FROM t; SELECT 2"),
        ("mssql", "BEGIN TRAN; UPDATE t SET n = 1; COMMIT"),
        ("clickhouse", "SELECT 'a\\';b'; SELECT 2"),
        ("clickhouse", "SELECT `col;name` FROM t; SELECT 2"),
    ];
    for driver in DRIVERS {
        for sql in [
            "SELECT * FROM t WHERE a = :a; UPDATE t SET b = :b WHERE a = :a",
            "SELECT 1; SELECT 2; SELECT 3",
            "",
            "   \n\t  ",
            "SELECT 1;",
        ] {
            agree(sql, driver).unwrap();
        }
    }
    for (driver, sql) in fixtures {
        agree(sql, driver).unwrap();
    }
}

#[test]
fn every_input_where_the_splitters_differ_is_listed_with_both_outputs() {
    let differences: [(&str, &str, &[&str], &[&str]); 15] = [
        (
            "clickhouse",
            "SELECT 1 /* outer /* inner */ ; */; SELECT 2",
            &["SELECT 1 /* outer /* inner */", "*/", "SELECT 2"],
            &["SELECT 1", "SELECT 2"],
        ),
        (
            "postgres",
            "COPY t FROM STDIN;\n1\tit's; DROP TABLE t\n\\.\nSELECT 1",
            &["COPY t FROM STDIN;\n1\tit's; DROP TABLE t\n\\.", "SELECT 1"],
            &["COPY t FROM STDIN", "1\tit's; DROP TABLE t\n\\.\nSELECT 1"],
        ),
        (
            "postgres",
            "CREATE RULE r AS ON INSERT TO t DO ALSO (INSERT INTO a VALUES (1); INSERT INTO b VALUES (2)); SELECT 1",
            &[
                "CREATE RULE r AS ON INSERT TO t DO ALSO (INSERT INTO a VALUES (1)",
                "INSERT INTO b VALUES (2))",
                "SELECT 1",
            ],
            &[
                "CREATE RULE r AS ON INSERT TO t DO ALSO (INSERT INTO a VALUES (1); INSERT INTO b VALUES (2))",
                "SELECT 1",
            ],
        ),
        (
            "postgres",
            "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; END; SELECT 2",
            &[
                "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1",
                "END",
                "SELECT 2",
            ],
            &[
                "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; END",
                "SELECT 2",
            ],
        ),
        (
            "postgres",
            "SELECT $$a$$$$b; SELECT 2",
            &["SELECT $$a$$$$b", "SELECT 2"],
            &["SELECT $$a$$$$b; SELECT 2"],
        ),
        (
            "mysql",
            "CREATE PROCEDURE p() BEGIN SELECT 1; END; SELECT 2",
            &["CREATE PROCEDURE p() BEGIN SELECT 1", "END", "SELECT 2"],
            &["CREATE PROCEDURE p() BEGIN SELECT 1; END", "SELECT 2"],
        ),
        (
            "mysql",
            "DELIMITER //\nSELECT 1; SELECT 2//\nDELIMITER ;\nSELECT 3;",
            &["DELIMITER //\nSELECT 1", "SELECT 2//\nDELIMITER", "SELECT 3"],
            &["SELECT 1; SELECT 2", "SELECT 3"],
        ),
        (
            "sqlite",
            "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE b SET n = 1; END; SELECT 1",
            &[
                "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE b SET n = 1",
                "END",
                "SELECT 1",
            ],
            &[
                "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE b SET n = 1; END",
                "SELECT 1",
            ],
        ),
        (
            "sqlite",
            "SELECT [a;b], `c;d` FROM t; SELECT 2",
            &["SELECT [a", "b], `c", "d` FROM t", "SELECT 2"],
            &["SELECT [a;b], `c;d` FROM t", "SELECT 2"],
        ),
        (
            "mssql",
            "UPDATE t SET n = 1\nGO\nSELECT 2",
            &["UPDATE t SET n = 1\nGO\nSELECT 2"],
            &["UPDATE t SET n = 1", "SELECT 2"],
        ),
        (
            "clickhouse",
            "SELECT 1 # it's\n; SELECT 2",
            &["SELECT 1 # it's\n; SELECT 2"],
            &["SELECT 1", "SELECT 2"],
        ),
        (
            "clickhouse",
            "SELECT 1 // it's\n; SELECT 2",
            &["SELECT 1 // it's\n; SELECT 2"],
            &["SELECT 1", "SELECT 2"],
        ),
        (
            "clickhouse",
            "SELECT x$$; SELECT 2",
            &["SELECT x$$", "SELECT 2"],
            &["SELECT x$$; SELECT 2"],
        ),
        (
            "duckdb",
            "SELECT $$'$$; BEGIN; UPDATE t SET a = 1",
            &["SELECT $$'$$; BEGIN; UPDATE t SET a = 1"],
            &["SELECT $$'$$", "BEGIN", "UPDATE t SET a = 1"],
        ),
        (
            "duckdb",
            "SELECT 1 /* outer /* */ ' */; BEGIN",
            &["SELECT 1 /* outer /* */ ' */; BEGIN"],
            &["SELECT 1", "BEGIN"],
        ),
    ];
    for (driver, sql, old, new) in differences {
        assert!(agree(sql, driver).is_err(), "{driver}: {sql:?}");
        assert_eq!(legacy_statements(sql, driver), old, "legacy {driver}: {sql:?}");
        assert_eq!(candidate_statements(sql, driver), new, "candidate {driver}: {sql:?}");
    }
}
