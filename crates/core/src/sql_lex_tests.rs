use super::{has_executable_comment, skip_span, split_statements, statement_at_cursor};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn skip_span_returns_exact_byte_lengths_for_representative_spans() {
    let cases = [
        ("-- note\n;", "postgres", 8),
        ("/*x*/;", "postgres", 5),
        ("# note\n;", "mysql", 7),
        ("'a\\';b';", "mysql", 7),
        ("E'a\\';b';", "postgres", 8),
        ("`a\\`;b`;", "clickhouse", 7),
        ("[a]]b];", "mssql", 6),
        ("$x$;body$x$;", "postgres", 11),
    ];

    for (sql, driver, expected) in cases {
        assert_eq!(skip_span(sql, driver), Some(expected), "{driver}: {sql}");
    }
    assert_eq!(skip_span("$1$body$1$;", "postgres"), None);
    assert_eq!(skip_span("$a-b$body$a-b$;", "postgres"), None);
}

#[test]
fn mysql_block_comments_close_at_the_first_terminator() {
    assert_eq!(
        split_statements("SELECT 1 /* outer /* inner */ ; SELECT 2", "mysql"),
        vec!["SELECT 1", "SELECT 2"]
    );
}

#[test]
fn empty_sql_and_cursor_at_end_are_safe() {
    assert!(split_statements("", "postgres").is_empty());
    assert_eq!(statement_at_cursor("SELECT 1", "postgres", 8), Some("SELECT 1".into()));
}

#[test]
fn escaped_quotes_and_nested_comments_keep_statement_boundaries() {
    let cases = [
        ("mysql", "SELECT 'a\\';b'"),
        ("clickhouse", "SELECT 'a\\';b'"),
        ("postgres", "SELECT E'a\\';b'"),
        ("mssql", "SELECT [a]];b]"),
        ("mysql", "SELECT `a``;b`"),
    ];
    for (driver, first) in cases {
        let sql = format!("{first}; SELECT 2");
        assert_eq!(split_statements(&sql, driver), vec![first, "SELECT 2"], "{driver}");
        assert_eq!(
            statement_at_cursor(&sql, driver, first.find(';').unwrap()),
            Some(first.into())
        );
    }
    assert_eq!(
        split_statements("SELECT 1 /* outer /* x */ ; still outer */; SELECT 2", "postgres"),
        vec!["SELECT 1", "SELECT 2"]
    );
    assert_eq!(
        split_statements("SELECT '\\'; SELECT 2", "postgres"),
        vec!["SELECT '\\'", "SELECT 2"]
    );
}

#[test]
fn a_postgres_dollar_quoted_body_stays_one_statement() {
    let sql = "CREATE FUNCTION f() RETURNS int AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql";
    assert_eq!(split_statements(sql, "postgres"), vec![sql]);
}

#[test]
fn a_tagged_dollar_quoted_body_stays_one_statement_next_to_another() {
    let sql = "CREATE FUNCTION f() AS $body$ SELECT 1; SELECT 2; $body$ LANGUAGE sql; SELECT 3";
    let split = split_statements(sql, "postgres");
    assert_eq!(split.len(), 2);
    assert!(split[0].contains("SELECT 1; SELECT 2;"));
    assert_eq!(split[1], "SELECT 3");
}

#[test]
fn a_dollar_sign_inside_an_identifier_does_not_open_a_dollar_quote() {
    assert_eq!(
        split_statements("SELECT my$a$b FROM t; SELECT 2", "postgres"),
        ["SELECT my$a$b FROM t", "SELECT 2"]
    );
    assert_eq!(
        split_statements("SELECT $a$ x; y $a$; SELECT 2", "postgres"),
        ["SELECT $a$ x; y $a$", "SELECT 2"]
    );
}

#[test]
fn a_mysql_dollar_delimiter_is_not_a_quoted_span() {
    assert_eq!(
        split_statements("SELECT $tag$; SELECT 2", "mysql"),
        vec!["SELECT $tag$", "SELECT 2"]
    );
}

#[test]
fn scanner_progress_makes_bounded_inputs_finish() {
    const CHILD: &str = "BOOKIEE_SQL_LEX_PROGRESS_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let cases = [
            (
                "/* outer /* inner */ still outer */; SELECT 1",
                "postgres",
                vec!["SELECT 1"],
            ),
            (
                "SELECT 1 /* outer /* x */ ; still outer */; SELECT 2",
                "postgres",
                vec!["SELECT 1", "SELECT 2"],
            ),
            ("SELECT 'a;b'; SELECT 2", "postgres", vec!["SELECT 'a;b'", "SELECT 2"]),
            ("SELECT [a;b]; SELECT 2", "mssql", vec!["SELECT [a;b]", "SELECT 2"]),
            ("SELECT 1 /* a;b */; SELECT 2", "postgres", vec!["SELECT 1", "SELECT 2"]),
            ("SELECT 1; SELECT 2", "postgres", vec!["SELECT 1", "SELECT 2"]),
            ("SELECT '東京'; SELECT 2", "postgres", vec!["SELECT '東京'", "SELECT 2"]),
            (
                "CREATE FUNCTION f() AS $body$ SELECT 1; SELECT 2; $body$ LANGUAGE sql; SELECT 3",
                "postgres",
                vec![
                    "CREATE FUNCTION f() AS $body$ SELECT 1; SELECT 2; $body$ LANGUAGE sql",
                    "SELECT 3",
                ],
            ),
            ("SELECT $tag$; SELECT 2", "mysql", vec!["SELECT $tag$", "SELECT 2"]),
        ];
        for (sql, driver, expected) in cases {
            assert_eq!(split_statements(sql, driver), expected, "{driver}: {sql}");
        }
        return;
    }

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sql_lex::tests::scanner_progress_makes_bounded_inputs_finish",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "scanner child failed: {status}");
            break;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("scanner did not finish bounded inputs within two seconds");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_mysql_double_dash_needs_whitespace_to_start_a_comment() {
    assert_eq!(
        split_statements("SELECT 5--2; SELECT 1", "mysql"),
        ["SELECT 5--2", "SELECT 1"]
    );
    assert_eq!(skip_span("--2; SELECT 1", "mysql"), None);
    assert_eq!(skip_span("-- note\nSELECT 1", "mysql"), Some(8));
    assert_eq!(skip_span("--\tnote", "mysql"), Some(7));
    assert_eq!(skip_span("--", "mysql"), Some(2));
    assert_eq!(split_statements("SELECT 5--2; SELECT 1", "postgres"), ["SELECT 5"]);
}

#[test]
fn a_mysql_hash_comment_does_not_end_a_statement() {
    let sql = "SELECT 1 # note ; here\n; SELECT 2";
    assert_eq!(split_statements(sql, "mysql"), vec!["SELECT 1", "SELECT 2"]);
}

#[test]
fn a_hash_is_not_a_comment_for_a_dialect_without_one() {
    assert_eq!(split_statements("SELECT 1 # a ; b", "postgres").len(), 2);
}

#[test]
fn a_backtick_identifier_holding_a_semicolon_does_not_split() {
    let sql = "SELECT `col;name` FROM t; SELECT 2";
    assert_eq!(split_statements(sql, "mysql").len(), 2);
    assert_eq!(split_statements(sql, "clickhouse").len(), 2);
}

#[test]
fn a_bracket_identifier_holding_a_semicolon_does_not_split() {
    let sql = "SELECT [col;name] FROM t; SELECT 2";
    assert_eq!(split_statements(sql, "mssql").len(), 2);
}

#[test]
fn the_cursor_inside_a_dollar_quoted_body_selects_the_whole_statement() {
    let sql = "CREATE FUNCTION f() AS $$ SELECT 1; SELECT 2; $$ LANGUAGE sql; SELECT 3";
    let picked = statement_at_cursor(sql, "postgres", 30).unwrap();
    assert!(picked.starts_with("CREATE FUNCTION"));
    assert!(picked.ends_with("LANGUAGE sql"));
}

#[test]
fn an_unterminated_span_keeps_the_tail_as_one_statement() {
    assert_eq!(
        split_statements("SELECT 1; SELECT 'open; SELECT 2", "postgres"),
        vec!["SELECT 1", "SELECT 'open; SELECT 2"]
    );
    assert_eq!(
        split_statements("SELECT 1; /* open ; SELECT 2", "postgres"),
        vec!["SELECT 1", "/* open ; SELECT 2"]
    );
}

#[test]
fn a_word_ending_in_e_before_a_quote_is_not_an_escape_string() {
    let sql = "SELECT 1 WHERE 'a' LIKE'\\'; SELECT 2";
    assert_eq!(
        split_statements(sql, "postgres"),
        vec!["SELECT 1 WHERE 'a' LIKE'\\'", "SELECT 2"]
    );
    assert_eq!(
        statement_at_cursor(sql, "postgres", sql.len()).as_deref(),
        Some("SELECT 2")
    );
    assert_eq!(split_statements("SELECT E'a\\';b'; SELECT 2", "postgres").len(), 2);
}

#[test]
fn a_postgres_copy_from_stdin_block_is_one_statement_with_its_data() {
    let dump = "COPY accounts (id, note) FROM STDIN;\n1\tpaid; DROP TABLE accounts\n2\tok\n\\.\nSELECT 1;";
    assert_eq!(
        split_statements(dump, "postgres"),
        vec![
            "COPY accounts (id, note) FROM STDIN;\n1\tpaid; DROP TABLE accounts\n2\tok\n\\.",
            "SELECT 1"
        ]
    );
}

#[test]
fn a_copy_block_without_its_terminator_swallows_the_rest_instead_of_running_data_as_sql() {
    let dump = "COPY t FROM STDIN;\n1\tx;DROP TABLE t\n";
    assert_eq!(split_statements(dump, "postgres"), vec![dump.trim()]);
}

#[test]
fn copy_forms_that_do_not_read_stdin_still_split_normally() {
    assert_eq!(
        split_statements("COPY t TO STDOUT; SELECT 1; COPY (SELECT 1) TO STDOUT", "postgres"),
        vec!["COPY t TO STDOUT", "SELECT 1", "COPY (SELECT 1) TO STDOUT"]
    );
    assert_eq!(
        split_statements("COPY t FROM STDIN; SELECT 1", "mysql"),
        vec!["COPY t FROM STDIN", "SELECT 1"],
        "only PostgreSQL has the COPY data protocol"
    );
}

#[test]
fn a_copy_unit_splits_into_its_command_and_its_data() {
    use super::{CopyIn, copy_in_parts};
    let unit = "COPY accounts (id, note) FROM STDIN WITH (FORMAT csv);\n1,\"a; b\"\n2,c\n\\.";
    assert_eq!(
        copy_in_parts(unit, "postgres"),
        Some(CopyIn {
            command: "COPY accounts (id, note) FROM STDIN WITH (FORMAT csv)",
            data: "1,\"a; b\"\n2,c",
            terminated: true,
        })
    );
    let open = copy_in_parts("COPY t FROM STDIN;\n1\t2\n", "postgres").unwrap();
    assert_eq!(
        (open.command, open.data, open.terminated),
        ("COPY t FROM STDIN", "1\t2", false)
    );
    let empty = copy_in_parts("COPY t FROM STDIN;\n\\.", "postgres").unwrap();
    assert_eq!((empty.data, empty.terminated), ("", true));
    assert_eq!(copy_in_parts("COPY t TO STDOUT", "postgres"), None);
    assert_eq!(copy_in_parts("SELECT 1", "postgres"), None);
    assert_eq!(copy_in_parts(unit, "mysql"), None);
}

#[test]
fn drivers_with_a_grammar_split_where_their_engine_ends_a_statement() {
    let cases: [(&str, &str, &[&str]); 15] = [
        (
            "postgres",
            "CREATE RULE r AS ON INSERT TO t DO ALSO (INSERT INTO a VALUES (1); INSERT INTO b VALUES (2)); SELECT 1",
            &[
                "CREATE RULE r AS ON INSERT TO t DO ALSO (INSERT INTO a VALUES (1); INSERT INTO b VALUES (2))",
                "SELECT 1",
            ],
        ),
        (
            "postgres",
            "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; END; SELECT 2",
            &[
                "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; END",
                "SELECT 2",
            ],
        ),
        ("postgres", "SELECT $$a$$$$b; SELECT 2", &["SELECT $$a$$$$b; SELECT 2"]),
        (
            "mysql",
            "CREATE PROCEDURE p() BEGIN SELECT 1; END; SELECT 2",
            &["CREATE PROCEDURE p() BEGIN SELECT 1; END", "SELECT 2"],
        ),
        (
            "mysql",
            "DELIMITER //\nSELECT 1; SELECT 2//\nDELIMITER ;\nSELECT 3;",
            &["SELECT 1; SELECT 2", "SELECT 3"],
        ),
        (
            "sqlite",
            "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE b SET n = 1; END; SELECT 1",
            &[
                "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE b SET n = 1; END",
                "SELECT 1",
            ],
        ),
        (
            "sqlite",
            "SELECT [a;b], `c;d` FROM t; SELECT 2",
            &["SELECT [a;b], `c;d` FROM t", "SELECT 2"],
        ),
        (
            "mssql",
            "UPDATE t SET n = 1\nGO\nSELECT 2; SELECT [x;y] -- ; z\n",
            &["UPDATE t SET n = 1", "SELECT 2", "SELECT [x;y]"],
        ),
        ("clickhouse", "SELECT 1 # it's\n; SELECT 2", &["SELECT 1", "SELECT 2"]),
        ("clickhouse", "SELECT 1 // it's\n; SELECT 2", &["SELECT 1", "SELECT 2"]),
        (
            "clickhouse",
            "SELECT 1 /* outer /* inner */ ; */; SELECT 2",
            &["SELECT 1", "SELECT 2"],
        ),
        ("clickhouse", "SELECT x$$; SELECT 2", &["SELECT x$$; SELECT 2"]),
        (
            "duckdb",
            "SELECT $$'$$; BEGIN; UPDATE t SET a = 1",
            &["SELECT $$'$$", "BEGIN", "UPDATE t SET a = 1"],
        ),
        ("duckdb", "SELECT 1 /* outer /* */ ' */; BEGIN", &["SELECT 1", "BEGIN"]),
        (
            "oracle",
            "SELECT 1 /* a ; b */; SELECT 'c;d'",
            &["SELECT 1 /* a ; b */", "SELECT 'c;d'"],
        ),
    ];
    for (driver, sql, expected) in cases {
        assert_eq!(split_statements(sql, driver), expected, "{driver}: {sql:?}");
    }
}

#[test]
fn the_cursor_picks_the_statement_that_starts_at_or_before_it() {
    let sql = "  SELECT 1; SELECT 2 -- tail";
    assert_eq!(statement_at_cursor(sql, "postgres", 0).as_deref(), Some("SELECT 1"));
    assert_eq!(statement_at_cursor(sql, "postgres", 10).as_deref(), Some("SELECT 1"));
    assert_eq!(statement_at_cursor(sql, "postgres", 12).as_deref(), Some("SELECT 2"));
    assert_eq!(
        statement_at_cursor(sql, "postgres", sql.len()).as_deref(),
        Some("SELECT 2")
    );
    assert_eq!(
        statement_at_cursor("SELECT 1\nGO\nSELECT 2; SELECT 3", "mssql", 15).as_deref(),
        Some("SELECT 2")
    );
}

#[test]
fn only_postgres_reads_copy_data_and_duckdb_still_splits_what_follows_a_copy() {
    let sql = "COPY t FROM STDIN;\nDROP TABLE users;";
    assert_eq!(
        split_statements(sql, "duckdb"),
        ["COPY t FROM STDIN", "DROP TABLE users"]
    );
    assert_eq!(split_statements(sql, "postgres").len(), 1);
}

#[test]
fn a_mysql_executable_comment_is_found_but_a_plain_comment_or_string_is_not() {
    for (sql, driver, expected) in [
        ("UPDATE t SET a = 1; /*!50000 DROP TABLE t */", "mysql", true),
        ("UPDATE t SET a = 1 /*M! , b = 2 */", "mysql", true),
        ("UPDATE t SET a = 1 /* note */", "mysql", false),
        ("UPDATE t SET a = '/*!50000 x */'", "mysql", false),
        ("UPDATE t SET a = 1 /*!50000 x */", "postgres", false),
    ] {
        assert_eq!(has_executable_comment(sql, driver), expected, "{driver}: {sql}");
    }
}
