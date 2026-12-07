use super::*;

fn plan_for(text: &str, grammar: SqlGrammar) -> ScriptPlan {
    ScriptPlan::build(text, grammar, LexicalSettings::default_for(grammar))
}

fn postgres_without_standard_strings() -> Lexing<'static> {
    Lexing {
        driver: "postgres",
        settings: LexicalSettings::from_postgres_standard_conforming_strings("off"),
    }
}

#[test]
fn run_all_splits_with_the_session_settings_instead_of_the_grammar_defaults() {
    let sql = r"SELECT 'path\'; SELECT 2;";
    assert!(script_statements(sql, "mysql").is_err());
    let planned = script_statements(
        sql,
        Lexing {
            driver: "mysql",
            settings: Some(LexicalSettings::from_mysql_sql_mode("NO_BACKSLASH_ESCAPES")),
        },
    )
    .unwrap();
    assert_eq!(planned.statements, [r"SELECT 'path\'", "SELECT 2"]);
    assert_eq!(
        planned.settings_check,
        Some(LexicalSettings::from_mysql_sql_mode("NO_BACKSLASH_ESCAPES"))
    );

    let planned = script_statements(r"SELECT '東京\'s'; SELECT 2", postgres_without_standard_strings()).unwrap();
    assert_eq!(planned.statements, [r"SELECT '東京\'s'", "SELECT 2"]);
}

#[test]
fn a_script_that_splits_the_same_under_every_setting_needs_no_check() {
    let planned = script_statements("SELECT 'plain'; SELECT \"name\"", "mysql").unwrap();
    assert_eq!(planned.settings_check, None);
    assert_eq!(script_statements("SELECT 1", "mysql").unwrap().settings_check, None);
}

#[test]
fn run_current_statement_uses_the_session_settings_at_a_unicode_cursor() {
    let sql = r"SELECT '東京\'s'; SELECT 'ü' AS second";
    let lexing = postgres_without_standard_strings();
    let second = sql.find("'ü'").unwrap() + "'ü".len();
    assert_eq!(
        statement_at_cursor(sql, lexing, second).as_deref(),
        Some("SELECT 'ü' AS second")
    );
    assert_eq!(
        statement_at_cursor(sql, lexing, sql.find("京").unwrap()).as_deref(),
        Some(r"SELECT '東京\'s'")
    );
    assert_eq!(statement_at_cursor(sql, "postgres", second), None);
    assert_eq!(
        statement_range_at(sql, lexing, second).map(|range| &sql[range]),
        Some("SELECT 'ü' AS second")
    );
}

#[test]
fn formatting_with_the_session_settings_keeps_each_statement() {
    let sql = r"select '東京\'s' from t; select 2";
    let lexing = postgres_without_standard_strings();
    let settings = lexing.settings_for(SqlGrammar::PostgreSql);
    let formatted = bookie_core::sql_format::format_script(sql, SqlGrammar::PostgreSql, settings);
    let planned = script_statements(&formatted, lexing).unwrap();
    assert_eq!(planned.statements.len(), 2, "{formatted}");
    assert!(formatted.contains(r"'東京\'s'"), "{formatted}");
}

#[test]
fn a_mysql_double_dash_without_a_space_is_subtraction_not_a_comment() {
    let planned = script_statements("SELECT 5--2; SELECT 1", "mysql").unwrap();
    assert_eq!(planned.statements, ["SELECT 5--2", "SELECT 1"]);
    let commented = script_statements("SELECT 5-- 2; SELECT 1\nSELECT 3", "mysql").unwrap();
    assert_eq!(commented.statements, ["SELECT 5-- 2; SELECT 1\nSELECT 3"]);
}

#[test]
fn jumping_moves_to_the_start_of_the_next_and_previous_statement() {
    let sql = "SELECT 1;
  SELECT 2;

SELECT 3";
    let second = sql.find("SELECT 2").unwrap();
    let third = sql.find("SELECT 3").unwrap();
    assert_eq!(adjacent_statement_start(sql, "postgres", 0, true), Some(second));
    assert_eq!(adjacent_statement_start(sql, "postgres", second, true), Some(third));
    assert_eq!(adjacent_statement_start(sql, "postgres", third, true), None);
    assert_eq!(adjacent_statement_start(sql, "postgres", third, false), Some(second));
    assert_eq!(
        adjacent_statement_start(sql, "postgres", second + 3, false),
        Some(second)
    );
    assert_eq!(adjacent_statement_start(sql, "postgres", 0, false), None);
}

#[test]
fn the_statement_range_covers_the_trimmed_statement_under_the_cursor() {
    let sql = "SELECT 1;\n  SELECT '東京' ;\nSELECT 3";
    let start = sql.find("SELECT '東京'").unwrap();
    let range = statement_range_at(sql, "postgres", start + 4).unwrap();
    assert_eq!(&sql[range], "SELECT '東京'");
    let plan = plan_for(sql, SqlGrammar::PostgreSql);
    let range = statement_range_in_plan(sql, &plan, start + 4).unwrap();
    assert_eq!(&sql[range], "SELECT '東京'");
    assert_eq!(statement_range_at("SELECT 'open", "postgres", 3), None);
    assert_eq!(statement_range_at("SELECT 1", "redis", 1), None);
}

#[test]
fn jumping_ignores_empty_statements_and_engines_without_a_grammar() {
    let sql = "SELECT 1;;;
SELECT 2";
    let second = sql.find("SELECT 2").unwrap();
    assert_eq!(adjacent_statement_start(sql, "postgres", 0, true), Some(second));
    assert_eq!(adjacent_statement_start(sql, "redis", 0, true), None);
}

#[test]
fn dialect_boundaries_and_unicode_cursor_are_preserved() {
    let sql = "CREATE FUNCTION f() RETURNS int AS $$ SELECT 1; SELECT 2; $$ LANGUAGE sql; SELECT '東京'";
    let planned = script_statements(sql, "postgres").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert_eq!(planned.error_policy, BatchErrorPolicy::StopScript);
    assert_eq!(
        statement_at_cursor(sql, "postgres", sql.find("東京").unwrap()),
        Some("SELECT '東京'".into())
    );
    let mssql_planned = script_statements("SELECT 1; SELECT 2\nGO\nSELECT 3", "mssql").unwrap();
    assert_eq!(mssql_planned.statements, vec!["SELECT 1; SELECT 2", "SELECT 3"]);
    assert_eq!(mssql_planned.error_policy, BatchErrorPolicy::ContinueNextBatch);
    assert_eq!(
        script_statements(
            "DELIMITER $$\nCREATE PROCEDURE p() BEGIN SELECT 1; END$$\nDELIMITER ;",
            "mysql"
        )
        .unwrap()
        .statements,
        vec!["CREATE PROCEDURE p() BEGIN SELECT 1; END"]
    );
    assert!(script_statements("SELECT 1\nGO 2", "mssql").is_err());
    assert!(script_statements("SELECT 'unfinished", "postgres").is_err());
}

#[test]
fn only_mssql_go_batches_continue_after_an_error() {
    for driver in ["postgres", "mysql", "sqlite", "clickhouse"] {
        assert_eq!(
            script_statements("SELECT 1", driver).unwrap().error_policy,
            BatchErrorPolicy::StopScript,
            "{driver}"
        );
    }
    assert_eq!(
        script_statements("SELECT 1", "mssql").unwrap().error_policy,
        BatchErrorPolicy::ContinueNextBatch
    );
    assert_eq!(
        script_statements("SELECT 1", "an-unknown-driver").unwrap().error_policy,
        BatchErrorPolicy::StopScript
    );
}

#[test]
fn an_unterminated_construct_elsewhere_does_not_block_a_clean_statement_at_the_cursor() {
    let sql = "SELECT 1; SELECT 'unfinished";
    assert_eq!(
        statement_at_cursor(sql, "postgres", sql.find("SELECT 1").unwrap()),
        Some("SELECT 1".into())
    );
    assert_eq!(
        statement_at_cursor(sql, "postgres", sql.find("'unfinished").unwrap()),
        None
    );
}

#[test]
fn malformed_tail_is_not_accepted_as_a_valid_script_prefix() {
    let sql = "SELECT :safe; SELECT 'unfinished :tail";
    let grammar = SqlGrammar::PostgreSql;
    let plan = plan_for(sql, grammar);

    assert!(!plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    assert!(script_statements(sql, "postgres").is_err());

    let parameters = bookie_core::extract_named_parameters(sql, "postgres");
    assert_eq!(parameters.names, ["safe"]);
    assert!(parameters.sql.ends_with("SELECT 'unfinished :tail"));

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.ends_with("SELECT 'unfinished :tail"));
    assert!(!plan_for(&formatted, grammar).diagnostics().is_empty());

    let facts = bookie_policy::classify(sql, "postgres");
    assert_eq!(facts.class, bookie_policy::StatementClass::Unparseable);
    assert!(facts.writes());
}

#[test]
fn value_contract_postgres_malformed_dollar_quote_blocks_every_script_consumer() {
    let sql = "SELECT :safe AS value; SELECT $tag$unfinished :tail; SELECT :after AS value";
    let grammar = SqlGrammar::PostgreSql;
    let plan = plan_for(sql, grammar);

    assert!(!plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    assert!(script_statements(sql, "postgres").is_err());
    assert_eq!(
        statement_at_cursor(sql, "postgres", sql.find(":safe").unwrap()),
        Some("SELECT :safe AS value".into())
    );
    assert_eq!(statement_at_cursor(sql, "postgres", sql.find("$tag$").unwrap()), None);

    let parameters = bookie_core::extract_named_parameters(sql, "postgres");
    assert_eq!(parameters.names, ["safe"]);
    assert!(
        parameters
            .sql
            .ends_with("SELECT $tag$unfinished :tail; SELECT :after AS value")
    );

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.ends_with("$tag$unfinished :tail; SELECT :after AS value"));
    assert!(!plan_for(&formatted, grammar).diagnostics().is_empty());

    let facts = bookie_policy::classify(sql, "postgres");
    assert_eq!(facts.class, bookie_policy::StatementClass::Unparseable);
    assert!(facts.writes());
    let decision = bookie_policy::evaluate(
        &bookie_policy::Principal::Agent {
            token: "test".into(),
            client: None,
            model: None,
        },
        bookie_core::Environment::Local,
        &facts,
        false,
        &bookie_policy::PolicyConfig::default().for_environment(bookie_core::Environment::Local),
        None,
    );
    assert!(matches!(
        decision,
        bookie_policy::Decision::Deny { ref rule, .. } if rule == "fail_closed_unparseable"
    ));
}

#[test]
fn sqlite_script_with_unclosed_comment_is_refused_before_execution() {
    let sql = "SELECT 1 AS first; SELECT 2 AS second; /* unfinished";
    assert!(script_statements(sql, "sqlite").is_err());
}

#[test]
fn value_contract_sqlite_malformed_tail_blocks_all_script_consumers() {
    let sql = "SELECT :safe AS value; SELECT 'unfinished :tail; SELECT :after AS value";
    let grammar = SqlGrammar::Sqlite;
    let plan = plan_for(sql, grammar);

    assert!(!plan.diagnostics().is_empty());
    assert!(script_statements(sql, "sqlite").is_err());
    assert_eq!(
        statement_at_cursor(sql, "sqlite", sql.find(":safe").unwrap()),
        Some("SELECT :safe AS value".into())
    );
    assert_eq!(
        statement_at_cursor(sql, "sqlite", sql.find("'unfinished").unwrap()),
        None
    );

    let parameters = bookie_core::extract_named_parameters(sql, "sqlite");
    assert_eq!(parameters.names, ["safe"]);
    assert!(
        parameters
            .sql
            .ends_with("SELECT 'unfinished :tail; SELECT :after AS value")
    );

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("SELECT 'unfinished :tail"));
    assert!(!plan_for(&formatted, grammar).diagnostics().is_empty());

    let facts = bookie_policy::classify(sql, "sqlite");
    assert_eq!(facts.class, bookie_policy::StatementClass::Unparseable);
    assert!(facts.writes());
    let config = bookie_policy::PolicyConfig::default().for_environment(bookie_core::Environment::Local);
    let decision = bookie_policy::evaluate(
        &bookie_policy::Principal::Agent {
            token: "test".into(),
            client: None,
            model: None,
        },
        bookie_core::Environment::Local,
        &facts,
        false,
        &config,
        None,
    );
    assert!(matches!(
        decision,
        bookie_policy::Decision::Deny { ref rule, .. } if rule == "fail_closed_unparseable"
    ));
}

#[test]
fn value_contract_clickhouse_malformed_heredoc_blocks_full_script_consumers() {
    let sql = "SELECT :safe AS value; SELECT $tag$unfinished :tail";
    let grammar = SqlGrammar::ClickHouse;
    let plan = plan_for(sql, grammar);

    assert!(!plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    assert!(script_statements(sql, "clickhouse").is_err());

    let parameters = bookie_core::extract_named_parameters(sql, "clickhouse");
    assert_eq!(parameters.names, ["safe"]);
    assert!(parameters.sql.ends_with("SELECT $tag$unfinished :tail"));

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.ends_with("$tag$unfinished :tail"));
    assert!(!plan_for(&formatted, grammar).diagnostics().is_empty());

    let facts = bookie_policy::classify(sql, "clickhouse");
    assert_eq!(facts.class, bookie_policy::StatementClass::Unparseable);
    assert!(facts.writes());
    let config = bookie_policy::PolicyConfig::default().for_environment(bookie_core::Environment::Local);
    let decision = bookie_policy::evaluate(
        &bookie_policy::Principal::Agent {
            token: "test".into(),
            client: None,
            model: None,
        },
        bookie_core::Environment::Local,
        &facts,
        false,
        &config,
        None,
    );
    assert!(matches!(
        decision,
        bookie_policy::Decision::Deny { ref rule, .. } if rule == "fail_closed_unparseable"
    ));
}

#[test]
fn value_contract_duckdb_malformed_tail_blocks_all_script_consumers() {
    let sql = "SELECT :safe AS value; SELECT 'unfinished :tail; SELECT :after AS value";
    let grammar = grammar_for("duckdb").unwrap();
    let plan = plan_for(sql, grammar);

    assert!(!plan.diagnostics().is_empty());
    assert!(script_statements(sql, "duckdb").is_err());
    assert_eq!(
        statement_at_cursor(sql, "duckdb", sql.find(":safe").unwrap()),
        Some("SELECT :safe AS value".into())
    );
    assert_eq!(
        statement_at_cursor(sql, "duckdb", sql.find("'unfinished").unwrap()),
        None
    );

    let parameters = bookie_core::extract_named_parameters(sql, "duckdb");
    assert_eq!(parameters.names, ["safe"]);
    assert!(
        parameters
            .sql
            .ends_with("SELECT 'unfinished :tail; SELECT :after AS value")
    );

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("SELECT 'unfinished :tail"));
    assert!(!plan_for(&formatted, grammar).diagnostics().is_empty());

    let facts = bookie_policy::classify(sql, "duckdb");
    assert_eq!(facts.class, bookie_policy::StatementClass::Unparseable);
    assert!(facts.writes());
    let config = bookie_policy::PolicyConfig::default().for_environment(bookie_core::Environment::Local);
    let decision = bookie_policy::evaluate(
        &bookie_policy::Principal::Agent {
            token: "test".into(),
            client: None,
            model: None,
        },
        bookie_core::Environment::Local,
        &facts,
        false,
        &config,
        None,
    );
    assert!(matches!(
        decision,
        bookie_policy::Decision::Deny { ref rule, .. } if rule == "fail_closed_unparseable"
    ));
}

#[test]
fn value_contract_mssql_malformed_tail_blocks_the_whole_go_script() {
    let sql = "SELECT :before AS value\r\nGO\r\nSELECT 'unfinished :inside\r\nGO\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MsSql;
    let plan = plan_for(sql, grammar);

    assert!(!plan.diagnostics().is_empty());
    assert!(script_statements(sql, "mssql").is_err());
    let parameters = bookie_core::extract_named_parameters(sql, "mssql");
    assert_eq!(parameters.names, ["before"]);
    assert!(parameters.sql.contains("SELECT 'unfinished :inside"));

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("SELECT 'unfinished :inside"));
    assert!(formatted.contains("GO"));
    assert!(!plan_for(&formatted, grammar).diagnostics().is_empty());

    let facts = bookie_policy::classify(sql, "mssql");
    assert_eq!(facts.class, bookie_policy::StatementClass::Unparseable);
    assert!(facts.writes());
    let config = bookie_policy::PolicyConfig::default().for_environment(bookie_core::Environment::Local);
    let decision = bookie_policy::evaluate(
        &bookie_policy::Principal::Agent {
            token: "test".into(),
            client: None,
            model: None,
        },
        bookie_core::Environment::Local,
        &facts,
        false,
        &config,
        None,
    );
    assert!(matches!(
        decision,
        bookie_policy::Decision::Deny { ref rule, .. } if rule == "fail_closed_unparseable"
    ));
}

#[test]
fn mssql_go_batches_keep_consumer_order_and_ignore_delimiter_comments() {
    let sql = "SELECT :read AS value\r\nGO -- :go_comment ;\r\nUPDATE dbo.items SET name = :name WHERE id = :id\r\nGO -- :next_comment ;\r\nSELECT :last AS value";
    let grammar = SqlGrammar::MsSql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 3);
    assert_eq!(plan.batches().len(), 3);
    assert_eq!(plan.batch_error_policy(), BatchErrorPolicy::ContinueNextBatch);

    let extracted = bookie_core::extract_named_parameters(sql, "mssql");
    assert_eq!(extracted.names, ["read", "name", "id", "last"]);
    let planned = script_statements(sql, "mssql").unwrap();
    assert_eq!(planned.statements.len(), 3);
    assert_eq!(planned.error_policy, BatchErrorPolicy::ContinueNextBatch);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("GO -- :go_comment ;"));
    assert!(formatted.contains("GO -- :next_comment ;"));
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    assert_eq!(reformatted.statements().len(), 3);

    let expected_classes = [
        bookie_policy::StatementClass::Select,
        bookie_policy::StatementClass::Update,
        bookie_policy::StatementClass::Select,
    ];
    for (index, statement) in reformatted.statements().iter().enumerate() {
        let sql = statement.text(&formatted);
        let parameters = bookie_core::extract_named_parameters(sql, "mssql");
        let facts = bookie_policy::classify(&parameters.sql, "mssql");
        assert_eq!(facts.class, expected_classes[index]);
        if expected_classes[index] == bookie_policy::StatementClass::Update {
            assert!(facts.has_where);
        }
    }
}

#[test]
fn mssql_go_repetition_is_preserved_and_refused_by_script_execution() {
    let sql = "SELECT :id AS value\nGO 2 -- :repeat_comment";
    let grammar = SqlGrammar::MsSql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.batches().len(), 1);
    assert_eq!(plan.batches()[0].repeat.get(), 2);
    assert!(script_statements(sql, "mssql").is_err());

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("GO 2 -- :repeat_comment"), "{formatted}");
    let reformatted = plan_for(&formatted, grammar);
    assert_eq!(reformatted.batches()[0].repeat.get(), 2);

    let parameters = bookie_core::extract_named_parameters(&formatted, "mssql");
    assert_eq!(parameters.names, ["id"]);
    let facts = bookie_policy::classify(&parameters.sql, "mssql");
    assert_eq!(facts.class, bookie_policy::StatementClass::Unparseable);
    assert!(facts.writes());
}

#[test]
fn mysql_delimiter_directives_agree_across_script_consumers() {
    let sql = "DELIMITER $$ -- :directive\r\nCREATE PROCEDURE p() BEGIN SELECT 'inside; :literal'; END$$\r\nDELIMITER ; -- :reset\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    let planned = script_statements(sql, "mysql").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert!(planned.statements[0].starts_with("CREATE PROCEDURE p()"));
    assert_eq!(planned.statements[1], "SELECT :after AS value");

    let extracted = bookie_core::extract_named_parameters(sql, "mysql");
    assert_eq!(extracted.names, ["after"]);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("DELIMITER $$ -- :directive"));
    assert!(formatted.contains("DELIMITER ; -- :reset"));
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    assert_eq!(reformatted.statements().len(), 2);
    assert_eq!(script_statements(&formatted, "mysql").unwrap().statements.len(), 2);

    let facts = reformatted
        .statements()
        .iter()
        .map(|statement| {
            let parameters = bookie_core::extract_named_parameters(statement.text(&formatted), "mysql");
            bookie_policy::classify(&parameters.sql, "mysql")
        })
        .collect::<Vec<_>>();
    assert_eq!(facts[0].class, bookie_policy::StatementClass::Unparseable);
    assert!(facts[0].writes());
    assert_eq!(facts[1].class, bookie_policy::StatementClass::Select);
    let decision = bookie_policy::evaluate(
        &bookie_policy::Principal::Agent {
            token: "test".into(),
            client: None,
            model: None,
        },
        bookie_core::Environment::Local,
        &facts[0],
        false,
        &bookie_policy::PolicyConfig::default().for_environment(bookie_core::Environment::Local),
        None,
    );
    assert!(matches!(
        decision,
        bookie_policy::Decision::Deny { ref rule, .. } if rule == "fail_closed_unparseable"
    ));
}

#[test]
fn mysql_slash_delimiter_is_preserved_across_planner_editor_and_parameters() {
    let sql = "DELIMITER //\r\nCREATE PROCEDURE q() BEGIN SELECT 'inside; // :literal'; END//\r\nDELIMITER ;\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);
    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);

    let planned = script_statements(sql, "mysql").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert!(planned.statements[0].starts_with("CREATE PROCEDURE q()"));
    assert_eq!(planned.statements[1], "SELECT :after AS value");
    assert_eq!(bookie_core::extract_named_parameters(sql, "mysql").names, ["after"]);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("DELIMITER //"));
    assert!(formatted.contains("DELIMITER ;"));
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    assert_eq!(reformatted.statements().len(), 2);
    assert_eq!(script_statements(&formatted, "mysql").unwrap().statements.len(), 2);
}

#[test]
fn mysql_slash_delimiter_inside_comments_does_not_end_routine() {
    let sql = "DELIMITER //\r\nCREATE PROCEDURE p() BEGIN SELECT 1 /* // :block */; -- // :line\r\nSELECT '// :literal'; END//\r\nDELIMITER ;\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    let planned = script_statements(sql, "mysql").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert!(planned.statements[0].contains("/* // :block */"));
    assert!(planned.statements[0].contains("-- // :line"));
    assert!(planned.statements[0].contains("'// :literal'"));
    assert!(planned.statements[0].ends_with("END"));
    assert_eq!(planned.statements[1], "SELECT :after AS value");
    assert_eq!(bookie_core::extract_named_parameters(sql, "mysql").names, ["after"]);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    let reformatted = script_statements(&formatted, "mysql").unwrap();
    assert_eq!(reformatted.statements.len(), 2);
    assert!(reformatted.statements[0].contains("/* // :block */"));
    assert!(reformatted.statements[0].contains("-- // :line"));
    assert!(reformatted.statements[1].contains("SELECT"));
    assert!(reformatted.statements[1].contains(":after AS value"));
    assert_eq!(
        bookie_core::extract_named_parameters(&formatted, "mysql").names,
        ["after"]
    );
}

#[test]
fn value_contract_mysql_short_delimiter_directive_keeps_routine_and_query_identity() {
    let sql =
        "\\d //\r\nCREATE PROCEDURE p() BEGIN SELECT 'inside // :literal'; END//\r\n\\d ;\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    let planned = script_statements(sql, "mysql").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert!(planned.statements[0].starts_with("CREATE PROCEDURE p()"));
    assert_eq!(planned.statements[1], "SELECT :after AS value");
    assert_eq!(bookie_core::extract_named_parameters(sql, "mysql").names, ["after"]);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("\\d //"));
    assert!(formatted.contains("\\d ;"));
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    assert_eq!(reformatted.statements().len(), 2);
    let reformatted_script = script_statements(&formatted, "mysql").unwrap();
    assert_eq!(reformatted_script.statements.len(), 2);
    assert!(reformatted_script.statements[0].starts_with("CREATE PROCEDURE p()"));
    assert!(reformatted_script.statements[0].contains("'inside // :literal'"));
    assert!(reformatted_script.statements[1].starts_with("SELECT"));
    assert!(reformatted_script.statements[1].contains(":after AS value"));
    assert_eq!(
        bookie_core::extract_named_parameters(&formatted, "mysql").names,
        ["after"]
    );

    let facts = bookie_policy::classify(&reformatted_script.statements[0], "mysql");
    assert_eq!(facts.class, bookie_policy::StatementClass::Unparseable);
    assert!(facts.writes());
    assert_eq!(
        bookie_policy::classify(&reformatted_script.statements[1], "mysql").class,
        bookie_policy::StatementClass::Select
    );
}

#[test]
fn mysql_colon_delimiter_does_not_leak_into_named_parameters() {
    let sql = "DELIMITER :\r\nCREATE PROCEDURE p() BEGIN SELECT ':inside' AS literal; SELECT 2 AS second; END:\r\nDELIMITER ;\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    let planned = script_statements(sql, "mysql").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert!(planned.statements[0].ends_with("END"), "{:?}", planned.statements[0]);
    assert!(planned.statements[0].contains("':inside'"));
    assert_eq!(planned.statements[1], "SELECT :after AS value");
    assert_eq!(bookie_core::extract_named_parameters(sql, "mysql").names, ["after"]);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("DELIMITER :"), "{formatted}");
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    let reformatted_script = script_statements(&formatted, "mysql").unwrap();
    assert_eq!(reformatted_script.statements.len(), 2);
    assert!(reformatted_script.statements[0].ends_with("END"));
    assert!(reformatted_script.statements[1].contains(":after AS value"));
    assert_eq!(
        bookie_core::extract_named_parameters(&formatted, "mysql").names,
        ["after"]
    );
}

#[test]
fn mysql_repeated_semicolon_delimiter_keeps_body_statements_together() {
    let sql = "DELIMITER ;;\r\nCREATE PROCEDURE p() BEGIN SELECT ':inside' AS first; SELECT 2 AS second; END;;\r\nDELIMITER ;\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    let planned = script_statements(sql, "mysql").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert!(planned.statements[0].starts_with("CREATE PROCEDURE p()"));
    assert!(planned.statements[0].contains("SELECT 2 AS second;"));
    assert_eq!(planned.statements[1], "SELECT :after AS value");
    assert_eq!(bookie_core::extract_named_parameters(sql, "mysql").names, ["after"]);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("DELIMITER ;;"));
    assert!(formatted.contains("DELIMITER ;"));
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    assert_eq!(reformatted.statements().len(), 2);
    assert_eq!(script_statements(&formatted, "mysql").unwrap().statements.len(), 2);
}

#[test]
fn mysql_word_character_delimiter_stops_at_keyword_boundary() {
    let sql = "DELIMITER xyz\r\nCREATE PROCEDURE p() BEGIN SELECT 'inside xyz; :literal'; SELECT prefixxyzsuffix AS embedded; ENDxyz\r\nDELIMITER ;\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    let planned = script_statements(sql, "mysql").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert!(planned.statements[0].starts_with("CREATE PROCEDURE p()"));
    assert!(planned.statements[0].contains("prefixxyzsuffix AS embedded"));
    assert!(planned.statements[0].ends_with("END"), "{:?}", planned.statements[0]);
    assert_eq!(planned.statements[1], "SELECT :after AS value");
    assert_eq!(bookie_core::extract_named_parameters(sql, "mysql").names, ["after"]);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("DELIMITER xyz"), "{formatted}");
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    assert_eq!(reformatted.statements().len(), 2);
    let reformatted_script = script_statements(&formatted, "mysql").unwrap();
    assert_eq!(reformatted_script.statements.len(), 2);
    assert!(reformatted_script.statements[0].contains("prefixxyzsuffix AS embedded"));
    assert_eq!(
        bookie_core::extract_named_parameters(&formatted, "mysql").names,
        ["after"]
    );
}

#[test]
fn mysql_quoted_delimiter_agrees_across_script_consumers() {
    let sql = "DELIMITER '_finish'\r\nCREATE PROCEDURE p() BEGIN SELECT 'inside _finish; :literal'; END_finish\r\nDELIMITER ';'\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    let planned = script_statements(sql, "mysql").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert!(planned.statements[0].starts_with("CREATE PROCEDURE p()"));
    assert!(planned.statements[0].ends_with("END"), "{:?}", planned.statements[0]);
    assert_eq!(planned.statements[1], "SELECT :after AS value");
    assert_eq!(bookie_core::extract_named_parameters(sql, "mysql").names, ["after"]);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("DELIMITER '_finish'"), "{formatted}");
    assert!(formatted.contains("DELIMITER ';'"), "{formatted}");
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    assert_eq!(reformatted.statements().len(), 2);
    assert_eq!(script_statements(&formatted, "mysql").unwrap().statements.len(), 2);
    assert_eq!(
        bookie_core::extract_named_parameters(&formatted, "mysql").names,
        ["after"]
    );
}

#[test]
fn mysql_punctuation_delimiter_preserves_hash_comments() {
    let sql = "DELIMITER #!\r\nCREATE PROCEDURE p() BEGIN # comment with :hidden\r\nSELECT 'inside #! :literal'; END#!\r\nDELIMITER ;\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);

    assert!(plan.diagnostics().is_empty());
    assert_eq!(plan.statements().len(), 2);
    let planned = script_statements(sql, "mysql").unwrap();
    assert_eq!(planned.statements.len(), 2);
    assert!(planned.statements[0].contains("# comment with :hidden"));
    assert!(planned.statements[0].contains("'inside #! :literal'"));
    assert!(planned.statements[0].ends_with("END"));
    assert_eq!(planned.statements[1], "SELECT :after AS value");
    assert_eq!(bookie_core::extract_named_parameters(sql, "mysql").names, ["after"]);

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("DELIMITER #!"), "{formatted}");
    let reformatted = plan_for(&formatted, grammar);
    assert!(reformatted.diagnostics().is_empty());
    let reformatted_script = script_statements(&formatted, "mysql").unwrap();
    assert_eq!(reformatted_script.statements.len(), 2);
    assert!(reformatted_script.statements[0].contains("# comment with :hidden"));
    assert!(reformatted_script.statements[1].starts_with("SELECT"));
    assert!(reformatted_script.statements[1].contains(":after AS value"));
    assert_eq!(
        bookie_core::extract_named_parameters(&formatted, "mysql").names,
        ["after"]
    );
}

#[test]
fn malformed_mysql_delimited_routine_blocks_the_whole_script() {
    let sql = "DELIMITER $$\r\nCREATE PROCEDURE p() BEGIN SELECT 'unfinished :inside\r\nEND$$\r\nDELIMITER ;\r\nSELECT :after AS value";
    let grammar = SqlGrammar::MySql;
    let plan = plan_for(sql, grammar);

    assert!(!plan.diagnostics().is_empty());
    assert!(script_statements(sql, "mysql").is_err());
    let parameters = bookie_core::extract_named_parameters(sql, "mysql");
    assert!(
        parameters.names.is_empty(),
        "malformed tail parameters are not executable"
    );

    let formatted = bookie_core::sql_format::format_script(sql, grammar, LexicalSettings::default_for(grammar));
    assert!(formatted.contains("'unfinished :inside"));
    assert!(!plan_for(&formatted, grammar).diagnostics().is_empty());
    let facts = bookie_policy::classify(sql, "mysql");
    assert_eq!(facts.class, bookie_policy::StatementClass::Unparseable);
    assert!(facts.writes());
    let decision = bookie_policy::evaluate(
        &bookie_policy::Principal::Agent {
            token: "test".into(),
            client: None,
            model: None,
        },
        bookie_core::Environment::Local,
        &facts,
        false,
        &bookie_policy::PolicyConfig::default().for_environment(bookie_core::Environment::Local),
        None,
    );
    assert!(matches!(
        decision,
        bookie_policy::Decision::Deny { ref rule, .. } if rule == "fail_closed_unparseable"
    ));

    let mut human_policy = bookie_policy::PolicyConfig::default().for_environment(bookie_core::Environment::Local);
    assert!(human_policy.human_approve_unparseable);
    let human_decision = bookie_policy::evaluate(
        &bookie_policy::Principal::human_gui(),
        bookie_core::Environment::Local,
        &facts,
        false,
        &human_policy,
        None,
    );
    assert!(matches!(
        human_decision,
        bookie_policy::Decision::RequireApproval { ref rule, .. }
            if rule == "fail_closed_unparseable"
    ));

    human_policy.human_approve_unparseable = false;
    let configured_human_decision = bookie_policy::evaluate(
        &bookie_policy::Principal::human_gui(),
        bookie_core::Environment::Local,
        &facts,
        false,
        &human_policy,
        None,
    );
    assert!(
        matches!(
            configured_human_decision,
            bookie_policy::Decision::RequireApproval { ref rule, .. }
                if rule == "human_dangerous_effect_approval"
        ),
        "{configured_human_decision:?}"
    );
}

mod policy_agreement {
    use super::super::script_statements;
    use bookie_policy::{StatementClass, classify};

    const DRIVERS: [&str; 6] = ["postgres", "mysql", "sqlite", "mssql", "clickhouse", "duckdb"];
    const BATCH_DRIVERS: [&str; 1] = ["mssql"];

    const SCRIPTS: &[&str] = &[
        "SELECT 1; SELECT 2",
        "SELECT ';' AS a; DELETE FROM t WHERE id = 1",
        "SELECT 1 -- ; DELETE FROM t\n; SELECT 2",
        "SELECT 1 /* ; DROP TABLE t; */ ; SELECT 2",
        "SELECT 1 /* outer /* inner ; */ still */; SELECT 2",
        "SELECT $$;$$; SELECT 2",
        "SELECT $tag$ a ; b $tag$; SELECT 2",
        "SELECT 'it''s; fine'; SELECT 2",
        "SELECT 'back\\'slash;'; SELECT 2",
        "SELECT \"semi;colon\" FROM t; SELECT 2",
        "SELECT `semi;colon` FROM t; SELECT 2",
        "SELECT [semi;colon] FROM t; SELECT 2",
        "SELECT 1;\nDELETE FROM t;\nUPDATE t SET a = 1 WHERE b = 2",
        "SELECT 1 # ; DELETE FROM t\n; SELECT 2",
        "BEGIN; UPDATE t SET a = 1 WHERE id = 1; COMMIT",
    ];

    fn inputs() -> Vec<(&'static str, String)> {
        let corpus = include_str!("../../policy/tests/classification_corpus.txt");
        let mut inputs: Vec<(&str, String)> = corpus
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('|');
                let name = fields.next()?;
                let driver = DRIVERS.iter().find(|known| **known == name)?;
                Some((*driver, fields.next()?.to_string()))
            })
            .collect();
        for driver in DRIVERS {
            inputs.extend(SCRIPTS.iter().map(|script| (driver, (*script).to_string())));
        }
        inputs
    }

    #[test]
    fn policy_never_reads_an_editor_split_script_as_one_parseable_statement() {
        let mut disagreements = Vec::new();
        for (driver, sql) in inputs() {
            let Ok(plan) = script_statements(&sql, driver) else {
                continue;
            };
            if plan.statements.len() < 2 {
                continue;
            }
            let whole = classify(&sql, driver);
            if !whole.is_multi_statement && whole.class != StatementClass::Unparseable {
                disagreements.push(format!(
                    "{driver}: {sql:?} -> {} editor statements",
                    plan.statements.len()
                ));
            }
        }
        assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
    }

    #[test]
    fn policy_reads_each_editor_statement_as_a_single_statement_outside_batch_engines() {
        let mut disagreements = Vec::new();
        for (driver, sql) in inputs()
            .into_iter()
            .filter(|(driver, _)| !BATCH_DRIVERS.contains(driver))
        {
            let Ok(plan) = script_statements(&sql, driver) else {
                continue;
            };
            for statement in &plan.statements {
                if classify(statement, driver).is_multi_statement {
                    disagreements.push(format!("{driver}: {statement:?} (from {sql:?})"));
                }
            }
        }
        assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
    }
}

#[test]
fn a_copy_from_stdin_block_runs_as_one_statement_with_its_data() {
    let sql = "COPY t FROM STDIN;\n1\tit's; DROP TABLE t\n\\.\nSELECT 1;";
    let planned = script_statements(sql, "postgres").unwrap();

    assert_eq!(
        planned.statements,
        ["COPY t FROM STDIN;\n1\tit's; DROP TABLE t\n\\.", "SELECT 1"]
    );
    let copy = bookie_core::sql_lex::copy_in_parts(&planned.statements[0], "postgres").unwrap();
    assert_eq!(
        (copy.command, copy.data, copy.terminated),
        ("COPY t FROM STDIN", "1\tit's; DROP TABLE t", true)
    );
}

#[test]
fn oversized_copy_is_refused_before_statement_is_owned() {
    let data = "x".repeat(bookie_core::sql_lex::MAX_COPY_DATA_BYTES + 1);
    let sql = format!("SELECT 0;\nCOPY t FROM STDIN;\n{data}\n\\.\nSELECT 1;");
    let error = script_statements(&sql, "postgres").unwrap_err();
    assert!(error.contains("64 MiB"), "{error}");
}

#[test]
fn copy_payload_at_limit_is_accepted_with_crlf_and_multiple_statements() {
    let data = "x".repeat(bookie_core::sql_lex::MAX_COPY_DATA_BYTES);
    let sql = format!("SELECT 1;\r\nCOPY t FROM STDIN;\r\n{data}\r\n\\.\r\nSELECT 2;");
    let plan = script_statements(&sql, "postgres").unwrap();
    assert_eq!(plan.statements.len(), 3);
    let copy = bookie_core::sql_lex::copy_in_parts(&plan.statements[1], "postgres").unwrap();
    assert!(copy.terminated);
    assert_eq!(copy.data.len(), bookie_core::sql_lex::MAX_COPY_DATA_BYTES);
}

#[test]
fn large_non_copy_statement_is_not_subject_to_copy_limit() {
    let data = "x".repeat(bookie_core::sql_lex::MAX_COPY_DATA_BYTES + 1);
    let sql = format!("SELECT '{data}';");
    let plan = script_statements(&sql, "postgres").unwrap();
    assert_eq!(plan.statements.len(), 1);
    assert!(plan.statements[0] == sql.trim_end_matches(';'));
}
