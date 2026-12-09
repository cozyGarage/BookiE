use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sqlparser::ast::Statement;
use syn::visit::Visit;

use super::legacy_oracle_tests as legacy_oracle;
use super::{StatementDetails, classify_statement};
use crate::effects::Effects;
use crate::parsed_sql::ParsedSql;

const DRIVERS: [&str; 7] = ["postgres", "mysql", "sqlite", "mssql", "duckdb", "clickhouse", "oracle"];

const LEAVES: [&str; 16] = [
    "SELECT 1",
    "SELECT id FROM accounts",
    "SELECT id FROM accounts FOR UPDATE",
    "SELECT pg_terminate_backend(1)",
    "SELECT set_config('a', 'b', false)",
    "SELECT sleep(1)",
    "SELECT writefile('x', 'y')",
    "SELECT lo_export(1, '/tmp/x')",
    "SELECT * INTO backup FROM t",
    "VALUES (1)",
    "TABLE t",
    "INSERT INTO t VALUES (1) RETURNING id",
    "UPDATE t SET a = 1 RETURNING id",
    "DELETE FROM t RETURNING id",
    "SELECT a FROM t UNION SELECT b FROM u",
    "SELECT * FROM a JOIN (SELECT pg_cancel_backend(2)) AS x ON true",
];

const WRAPPERS: [&str; 16] = [
    "SELECT * FROM ({}) AS d",
    "SELECT ({}) AS v",
    "SELECT 1 WHERE EXISTS ({})",
    "SELECT * FROM t WHERE id IN ({})",
    "SELECT coalesce(({}), 0)",
    "SELECT CAST(({}) AS text)",
    "SELECT CASE WHEN ({}) IS NULL THEN 1 ELSE ({}) END",
    "WITH c AS ({}) SELECT * FROM c",
    "SELECT * FROM a JOIN ({}) AS d ON d.id = (SELECT 1)",
    "SELECT count(*) FILTER (WHERE a IN ({})) FROM t",
    "SELECT pg_terminate_backend(({}))",
    "SELECT upper(({})) || lower(({}))",
    "SELECT * FROM a JOIN t ON t.id IN ({})",
    "SELECT max(a) FROM t GROUP BY b HAVING max(a) > ({})",
    "SELECT * FROM a, (({}) UNION ALL (SELECT 2)) AS u",
    "SELECT - ({}) AS n, (SELECT 1) BETWEEN 0 AND ({})",
];

fn summary(details: &StatementDetails) -> (super::StatementClass, Effects, Vec<String>, bool, bool) {
    (
        details.class,
        details.effects,
        details.tables.clone(),
        details.has_where,
        details.contains_unscoped_dml,
    )
}

fn assert_same(sql: &str, driver: &str) -> usize {
    let parsed = ParsedSql::new(sql, driver);
    let Ok(statements) = parsed.statements() else {
        return 0;
    };
    for statement in statements {
        assert_same_statement(statement, sql, driver);
    }
    statements.len()
}

fn assert_same_statement(statement: &Statement, sql: &str, driver: &str) {
    assert_eq!(
        summary(&classify_statement(statement)),
        summary(&legacy_oracle::classify_statement(statement)),
        "{driver}: {sql}"
    );
}

fn collect_rust_sources(directory: &Path, sources: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort();
    for path in entries {
        let file_type = fs::symlink_metadata(&path)?.file_type();
        if file_type.is_dir() {
            collect_rust_sources(&path, sources)?;
        } else if file_type.is_file() && path.extension().is_some_and(|extension| extension == "rs") {
            sources.push(path);
        }
    }
    Ok(())
}

#[derive(Default)]
struct StringLiteralCollector {
    literals: Vec<String>,
}

impl<'ast> Visit<'ast> for StringLiteralCollector {
    fn visit_lit_str(&mut self, literal: &'ast syn::LitStr) {
        self.literals.push(literal.value());
    }
}

fn policy_manifest_dir(compiled_manifest: &Path, working_dir: &Path) -> Option<PathBuf> {
    let has_sources = |path: &Path| path.join("src").is_dir() && path.join("tests").is_dir();
    if has_sources(compiled_manifest) {
        return Some(compiled_manifest.to_path_buf());
    }
    working_dir.ancestors().find_map(|directory| {
        let package = directory.join("crates/policy");
        if has_sources(&package) {
            Some(package)
        } else if has_sources(directory) {
            Some(directory.to_path_buf())
        } else {
            None
        }
    })
}

fn policy_source_literals() -> Vec<String> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let working_dir = std::env::current_dir().expect("test working directory is available");
    let manifest = policy_manifest_dir(&manifest, &working_dir)
        .expect("policy source tree is available from the compiled or remapped workspace path");
    let mut sources = Vec::new();
    for directory in [manifest.join("src"), manifest.join("tests")] {
        if directory.is_dir() {
            collect_rust_sources(&directory, &mut sources).expect("policy source tree is readable");
        }
    }
    sources.sort();
    let mut collector = StringLiteralCollector::default();
    for path in sources {
        let source = fs::read_to_string(&path).expect("policy Rust source is readable");
        let parsed = syn::parse_file(&source).expect("policy Rust source parses");
        collector.visit_file(&parsed);
    }
    collector.literals
}

fn nested_corpus() -> Vec<String> {
    let mut corpus: Vec<String> = LEAVES.iter().map(|leaf| (*leaf).to_owned()).collect();
    let mut frontier = corpus.clone();
    for _ in 0..2 {
        frontier = frontier
            .iter()
            .flat_map(|inner| WRAPPERS.iter().map(move |wrapper| wrapper.replace("{}", inner)))
            .collect();
        corpus.extend(frontier.iter().cloned());
    }
    corpus
}

#[test]
fn the_select_walk_matches_the_legacy_helpers_on_the_recorded_corpus() {
    let corpus = include_str!("../../tests/classification_corpus.txt");
    let mut statements = 0;
    for line in corpus.lines() {
        let mut fields = line.split('|');
        let (Some(recorded_driver), Some(sql)) = (fields.next(), fields.next()) else {
            continue;
        };
        statements += assert_same(sql, recorded_driver);
        for driver in DRIVERS {
            statements += assert_same(sql, driver);
        }
    }
    assert!(statements > 500, "only {statements} statements compared");
}

#[test]
fn the_select_walk_matches_the_legacy_helpers_on_every_policy_test_literal() {
    let mut statements = 0;
    for literal in policy_source_literals() {
        for driver in DRIVERS {
            statements += assert_same(&literal, driver);
        }
    }
    assert!(statements > 5_000, "only {statements} statements compared");
}

#[test]
fn policy_source_discovery_falls_back_to_the_remapped_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let policy = workspace.path().join("crates/policy");
    fs::create_dir_all(policy.join("src")).unwrap();
    fs::create_dir_all(policy.join("tests")).unwrap();

    assert_eq!(
        policy_manifest_dir(&workspace.path().join("build-agent/crates/policy"), workspace.path()),
        Some(policy),
    );
}

#[test]
fn the_select_walk_matches_the_legacy_helpers_on_generated_nesting() {
    let mut statements = 0;
    for sql in nested_corpus() {
        for driver in DRIVERS {
            statements += assert_same(&sql, driver);
        }
    }
    assert!(statements > 10_000, "only {statements} statements compared");
}
