use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use bookie_app_services::operation_control::bounded_with;
use bookie_app_services::statement_plan::script_statements;
use bookie_core::sql_syntax::SqlGrammar;
use bookie_core::{QueryResultBudget, Value};
use bookie_gpui::live::{LiveSession, LiveTable, QueryFailure};
use bookie_gpui::source::ResultSource;
use tokio_util::sync::CancellationToken;

const MAX_SCRIPT_STATEMENTS: usize = 64;
pub(crate) const QUERY_READ_DEADLINE_SECS: u32 = 30;

pub(crate) struct Execution {
    statements: Vec<String>,
    params: Vec<Value>,
    schema: Option<String>,
}

pub(crate) struct Outcome {
    pub sql: String,
    pub elapsed: Duration,
    pub result: Result<Vec<LiveTable>, QueryFailure>,
}

impl Execution {
    pub fn plan(sql: &str, params: Vec<Value>, driver: &str, schema: &str) -> Result<Self, String> {
        let schema = bookie_app_services::schema_context::schema_context_for_run(driver, schema, true)
            .map_err(|_| "The selected schema is invalid or unsupported on this connection".to_owned())?;
        let Some(grammar) = bookie_app_services::result_editability::grammar_for_driver(driver) else {
            return Ok(Self {
                statements: vec![sql.to_owned()],
                params,
                schema,
            });
        };
        let plan = script_statements(sql, driver)?;
        if plan.statements.is_empty() {
            return Err("Type a statement first".into());
        }
        if plan.settings_check.is_some() {
            return Err("Statement boundaries depend on the server SQL mode. Run these statements separately".into());
        }
        if plan.statements.len() > MAX_SCRIPT_STATEMENTS {
            return Err(format!("Run at most {MAX_SCRIPT_STATEMENTS} statements together"));
        }
        if plan.statements.len() > 1 && !params.is_empty() {
            return Err("Run parameterized statements one at a time".into());
        }
        let keep_original = plan.source_ranges.first().is_some_and(|range| {
            let directive = match grammar {
                SqlGrammar::MsSql => "GO",
                SqlGrammar::MySql => "DELIMITER",
                _ => return true,
            };
            ![&sql[..range.start], &sql[range.end..]]
                .iter()
                .flat_map(|outside| outside.lines())
                .filter_map(|line| line.split_whitespace().next())
                .any(|word| word.eq_ignore_ascii_case(directive))
        });
        let statements = if plan.statements.len() == 1 && keep_original {
            vec![sql.to_owned()]
        } else {
            plan.statements
        };
        Ok(Self {
            statements,
            params,
            schema,
        })
    }

    pub fn run(self, session: &Arc<LiveSession>, cancel: CancellationToken) -> Vec<Outcome> {
        let query_timeout_secs = session.query_timeout_secs();
        let control = statement_control(&cancel, query_timeout_secs);
        let mut outcomes = Vec::new();
        let mut budget = QueryResultBudget::default();
        let needs_session = self.schema.is_some() || self.statements.len() > 1;
        let shared = if needs_session {
            match session.open_editor_session(&control) {
                Ok(shared) => Some(shared),
                Err(error) => return vec![failure(&self.statements[0], error)],
            }
        } else {
            None
        };
        if let Some(schema) = self.schema.as_deref()
            && let Err(mut error) = session.run_editor_batch(
                shared.as_ref(),
                schema,
                &[],
                &statement_control(&cancel, query_timeout_secs),
                &mut budget,
            )
        {
            error.message = format!("Could not apply the selected schema or database: {}", error.message);
            error.position = None;
            outcomes.push(failure(&self.statements[0], error));
        }
        let total = self.statements.len();
        if outcomes.is_empty() {
            for (index, sql) in self.statements.into_iter().enumerate() {
                let (started, clock) = (Instant::now(), SystemTime::now());
                let control = statement_control(&cancel, query_timeout_secs);
                let result = session.run_editor_batch(shared.as_ref(), &sql, &self.params, &control, &mut budget);
                let elapsed = started.elapsed();
                let rows = result
                    .as_ref()
                    .ok()
                    .and_then(|tables| i64::try_from(tables.iter().map(ResultSource::total).sum::<u64>()).ok());
                let error = result.as_ref().err().map(|error| error.message.clone());
                session.record_history(&sql, clock, elapsed, rows, error);
                let failed = result.is_err();
                let result = result.map_err(|error| name_failed_statement(error, &sql, index, total));
                outcomes.push(Outcome { sql, elapsed, result });
                if failed {
                    break;
                }
            }
        }
        if let Some(shared) = shared
            && let Err(error) = session.close_editor_session(shared)
        {
            outcomes.push(failure("Close query session", error));
        }
        outcomes
    }
}

fn statement_control(cancel: &CancellationToken, query_timeout_secs: Option<u32>) -> bookie_core::OperationControl {
    let timeout_secs =
        bookie_app_services::operation_control::effective_timeout(query_timeout_secs, QUERY_READ_DEADLINE_SECS);
    bounded_with(timeout_secs, cancel.clone())
}

fn name_failed_statement(mut error: QueryFailure, sql: &str, index: usize, total: usize) -> QueryFailure {
    if let Some(hint) = bookie_app_services::sql_lookalikes::lookalike_hint(sql) {
        error.message = format!("{}. {hint}", error.message.trim_end_matches('.'));
    }
    if total > 1 {
        error.message = format!("Statement {} of {total} failed: {}", index + 1, error.message);
    }
    error
}

fn failure(sql: &str, error: QueryFailure) -> Outcome {
    Outcome {
        sql: sql.to_owned(),
        elapsed: Duration::ZERO,
        result: Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_statement_gets_a_fresh_deadline_and_shares_cancellation() {
        let cancel = CancellationToken::new();
        let first = statement_control(&cancel, None);
        std::thread::sleep(Duration::from_millis(5));
        let second = statement_control(&cancel, None);
        assert!(second.deadline() > first.deadline());
        cancel.cancel();
        assert!(first.cancellation_token().is_cancelled());
        assert!(second.cancellation_token().is_cancelled());
    }

    #[test]
    fn configured_connection_timeout_reaches_the_query_deadline() {
        let cancel = CancellationToken::new();
        let before = tokio::time::Instant::now();
        let control = statement_control(&cancel, Some(2));
        let deadline = control.deadline().expect("a configured timeout has a deadline");
        assert!(deadline >= before + Duration::from_secs(2));
        assert!(deadline <= before + Duration::from_secs(3));
    }

    #[test]
    fn missing_connection_timeout_keeps_the_existing_default() {
        let before = tokio::time::Instant::now();
        let default = statement_control(&CancellationToken::new(), None);
        let deadline = default.deadline().expect("the GPUI default has a deadline");
        assert!(deadline >= before + Duration::from_secs(u64::from(QUERY_READ_DEADLINE_SECS)));
        assert!(deadline <= before + Duration::from_secs(u64::from(QUERY_READ_DEADLINE_SECS) + 1));
    }

    #[test]
    fn multiple_sqlite_reads_keep_their_values_and_cancel_before_dispatch() {
        let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
        let path = std::path::PathBuf::from(manifest_dir).join("tests/fixtures/orders.sqlite");
        let session = LiveSession::open(&bookie_gpui::live::Origin::File(path)).unwrap();
        let plan = Execution::plan("SELECT 11; SELECT 22", vec![], "sqlite", "").unwrap();
        let outcomes = plan.run(&session, CancellationToken::new());
        assert_eq!(outcomes.len(), 2);
        for (outcome, expected) in outcomes.iter().zip([11, 22]) {
            let tables = outcome.result.as_ref().unwrap();
            assert_eq!(tables.len(), 1);
            assert_eq!(tables[0].row(0), vec![Value::Int(expected)]);
        }
        let cancel = CancellationToken::new();
        cancel.cancel();
        let outcomes = Execution::plan("SELECT 11; SELECT 22", vec![], "sqlite", "")
            .unwrap()
            .run(&session, cancel);
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].result.is_err());
    }

    #[test]
    fn mssql_runs_one_batch_without_sending_the_go_directive() {
        let sql = "DECLARE @x INT = 7; SELECT @x;\nGO";
        let plan = Execution::plan(sql, vec![], "mssql", "").unwrap();
        assert_eq!(plan.statements, ["DECLARE @x INT = 7; SELECT @x;"]);
    }

    #[test]
    fn a_selected_schema_uses_the_quoted_session_statement() {
        let plan = Execution::plan("SELECT * FROM invoices", vec![], "postgres", "accounts 2026").unwrap();
        assert_eq!(plan.schema.as_deref(), Some("SET search_path TO \"accounts 2026\""));
        assert_eq!(plan.statements, ["SELECT * FROM invoices"]);
    }
}

mod stream;
pub(crate) use stream::{PageEvent, stream_failure};
