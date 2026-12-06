use bookie_core::sql_syntax::SqlGrammar;
use bookie_core::sql_syntax::script::{LexicalSettings, ScriptPlan};

pub(crate) fn script_statements(sql: &str, driver_id: &str) -> Vec<String> {
    if driver_id == "mssql" {
        return mssql_script_statements(sql);
    }
    bookie_core::sql_lex::split_statements(sql, driver_id)
}

fn mssql_script_statements(sql: &str) -> Vec<String> {
    let grammar = SqlGrammar::MsSql;
    let plan = ScriptPlan::build(sql, grammar, LexicalSettings::default_for(grammar));
    plan.statements()
        .iter()
        .flat_map(|statement| {
            let batch = statement.text(sql).trim();
            if batch.is_empty() {
                return Vec::new();
            }
            if is_mssql_routine_definition(batch) {
                return vec![batch.to_string()];
            }
            bookie_core::sql_lex::split_statements(batch, "mssql")
        })
        .collect()
}

fn is_mssql_routine_definition(sql: &str) -> bool {
    let parsed = crate::parsed_sql::ParsedSql::new(sql, "mssql");
    parsed.statements().is_ok_and(|statements| {
        matches!(
            statements.first(),
            Some(sqlparser::ast::Statement::CreateProcedure { .. })
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::classify;
    use crate::rules::shared_connection_decision;

    const TRIGGER: &str = "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE b SET n = n + 1; END; SELECT 1;";

    #[test]
    fn a_trigger_body_stays_in_one_statement() {
        let statements = script_statements(TRIGGER, "sqlite");

        assert_eq!(statements.len(), 2, "{statements:?}");
        assert!(statements[0].starts_with("CREATE TRIGGER"), "{statements:?}");
        assert!(statements[0].contains("END"), "{statements:?}");
        assert!(statements[1].starts_with("SELECT 1"), "{statements:?}");
    }

    #[test]
    fn a_trigger_script_is_not_mistaken_for_transaction_control() {
        let decision = shared_connection_decision(TRIGGER, "sqlite", &classify(TRIGGER, "sqlite"));

        assert!(decision.is_none(), "{decision:?}");
    }

    #[test]
    fn transaction_control_in_a_batch_is_still_judged_statement_by_statement() {
        let closed = "BEGIN; UPDATE x SET a = 1; COMMIT";
        let open = "BEGIN; UPDATE x SET a = 1";

        assert!(shared_connection_decision(closed, "sqlite", &classify(closed, "sqlite")).is_none());
        let refused = shared_connection_decision(open, "sqlite", &classify(open, "sqlite"));
        assert_eq!(
            refused.map(|decision| decision.rule_name().to_string()).as_deref(),
            Some("transaction_control_needs_session")
        );
    }

    #[test]
    fn transaction_control_after_a_trigger_is_still_refused_on_a_shared_connection() {
        let trigger = "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE b SET n = n + 1; END";
        for sql in [
            format!("{trigger}; BEGIN; UPDATE x SET a = 1"),
            format!("{trigger}; COMMIT"),
            format!("{trigger}; BEGIN; BEGIN"),
        ] {
            let decision = shared_connection_decision(&sql, "sqlite", &classify(&sql, "sqlite"));
            assert_eq!(
                decision.map(|decision| decision.rule_name().to_string()).as_deref(),
                Some("transaction_control_needs_session"),
                "{sql}"
            );
        }
    }

    #[test]
    fn a_whole_transaction_around_a_trigger_is_accepted_as_one_batch() {
        let sql = "BEGIN; CREATE TRIGGER t AFTER INSERT ON a BEGIN SELECT 1; END; COMMIT";

        assert!(shared_connection_decision(sql, "sqlite", &classify(sql, "sqlite")).is_none());
    }

    #[test]
    fn routine_bodies_remain_one_statement_for_their_dialect() {
        let mut failures = Vec::new();
        for (driver, sql) in [
            ("mysql", "CREATE PROCEDURE p() BEGIN SELECT 1; END; SELECT 2;"),
            (
                "postgres",
                "CREATE FUNCTION f() RETURNS integer LANGUAGE SQL BEGIN ATOMIC SELECT 1; END; SELECT 2;",
            ),
            ("mssql", "CREATE PROCEDURE p AS BEGIN SELECT 1; END;"),
        ] {
            let statements = script_statements(sql, driver);

            if statements.len() != if driver == "mssql" { 1 } else { 2 }
                || !statements[0].starts_with("CREATE ")
                || !statements[0].contains("END")
            {
                failures.push(format!("{driver}: {statements:?}"));
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn mssql_routine_with_go_keeps_the_body_and_following_batch_separate() {
        let sql = "CREATE PROCEDURE p AS BEGIN SELECT 1; END;\nGO\nSELECT 2;";
        let statements = script_statements(sql, "mssql");

        assert_eq!(statements.len(), 2, "{statements:?}");
        assert!(statements[0].starts_with("CREATE PROCEDURE"), "{statements:?}");
        assert!(statements[0].contains("END"), "{statements:?}");
        assert!(statements[1].starts_with("SELECT 2"), "{statements:?}");
        assert!(shared_connection_decision(sql, "mssql", &classify(sql, "mssql")).is_none());
    }

    #[test]
    fn mssql_transaction_after_a_routine_go_batch_is_still_refused() {
        let sql = "CREATE PROCEDURE p AS BEGIN SELECT 1; END;\nGO\nBEGIN TRAN; UPDATE t SET n = 1;";
        let decision = shared_connection_decision(sql, "mssql", &classify(sql, "mssql"));

        assert!(decision.is_some(), "{decision:?}");
    }

    #[test]
    fn routine_ddl_is_not_mistaken_for_an_unclosed_shared_transaction() {
        for (driver, sql) in [
            ("mysql", "CREATE PROCEDURE p() BEGIN SELECT 1; END; SELECT 2;"),
            (
                "postgres",
                "CREATE FUNCTION f() RETURNS integer LANGUAGE SQL BEGIN ATOMIC SELECT 1; END; SELECT 2;",
            ),
            ("mssql", "CREATE PROCEDURE p AS BEGIN SELECT 1; END;"),
        ] {
            let decision = shared_connection_decision(sql, driver, &classify(sql, driver));

            assert!(decision.is_none(), "{driver}: {decision:?}");
        }
    }

    #[test]
    fn drivers_without_a_script_grammar_keep_the_plain_splitter() {
        for driver in ["redis", "oracle", "cassandra"] {
            assert_eq!(
                script_statements("SELECT 1; BEGIN", driver),
                ["SELECT 1", "BEGIN"],
                "{driver}"
            );
        }
    }

    #[test]
    fn every_driver_with_a_grammar_judges_the_statements_its_plan_runs() {
        let sql = "SELECT $$'$$; SELECT 1 /* a /* b */ ' */; SELECT 2 # it's\n; BEGIN; UPDATE t SET a = 1";
        for driver in ["postgres", "mysql", "sqlite", "clickhouse", "duckdb"] {
            let grammar = bookie_core::sql_syntax::grammar_for_driver(driver).unwrap();
            let settings = LexicalSettings::default_for(grammar).for_driver(driver);
            let planned: Vec<String> = ScriptPlan::build(sql, grammar, settings)
                .statements()
                .iter()
                .map(|statement| statement.text(sql).trim().to_string())
                .collect();
            assert_eq!(script_statements(sql, driver), planned, "{driver}");
        }
    }

    #[test]
    fn a_statement_after_copy_from_stdin_stays_visible_to_policy_outside_postgres() {
        let sql = "COPY t FROM STDIN;\nDROP TABLE users;";
        for driver_id in ["duckdb", "clickhouse", "sqlite", "mysql", "mssql"] {
            assert_eq!(
                script_statements(sql, driver_id),
                ["COPY t FROM STDIN", "DROP TABLE users"],
                "driver {driver_id}"
            );
            let facts = classify(sql, driver_id);
            assert_eq!(
                facts.class,
                crate::classify::StatementClass::Unparseable,
                "{driver_id}: {facts:?}"
            );
            assert!(facts.writes(), "driver {driver_id}");
        }
    }

    #[test]
    fn a_transaction_hidden_behind_a_quote_the_engine_lexes_away_is_still_refused() {
        for (driver, sql) in [
            ("duckdb", "SELECT $$'$$; BEGIN; UPDATE t SET a = 1"),
            ("duckdb", "SELECT 1 /* outer /* */ ' */; BEGIN; UPDATE t SET a = 1"),
            (
                "clickhouse",
                "SELECT 1 # it's\n; BEGIN TRANSACTION; INSERT INTO t VALUES (1)",
            ),
            (
                "clickhouse",
                "SELECT 1 // it's\n; BEGIN TRANSACTION; INSERT INTO t VALUES (1)",
            ),
        ] {
            let decision = shared_connection_decision(sql, driver, &classify(sql, driver));
            assert!(decision.is_some(), "{driver}: {sql}");
        }
    }

    #[test]
    fn explicit_tsql_transaction_checks_survive_batch_planning() {
        for (sql, driver, denied) in [
            ("BEGIN TRAN; UPDATE t SET n = 1", "mssql", true),
            ("BEGIN TRAN; UPDATE t SET n = 1; COMMIT", "mssql", false),
            ("BEGIN; SELECT 1", "postgres", true),
            ("BEGIN; SELECT 1; COMMIT", "postgres", false),
            ("START TRANSACTION; SELECT 1", "mysql", true),
            ("START TRANSACTION; SELECT 1; COMMIT", "mysql", false),
        ] {
            let decision = shared_connection_decision(sql, driver, &classify(sql, driver));
            assert_eq!(decision.is_some(), denied, "{driver}: {sql}: {decision:?}");
        }
    }
}
