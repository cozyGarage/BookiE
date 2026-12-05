#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_data_integrity::{duckdb, judge_and_report, load_corpus, routes, runner};

#[tokio::test]
async fn two_grid_edits_are_saved_together() {
    use bookie_app_services::cell_save_plan::{CellChange, SaveTarget, plan_cell_saves};
    use bookie_core::{Connection, Value};
    use bookie_data_integrity::governed::{control, open_writable};

    let server = duckdb::start("duckdb");
    server
        .run_sql("CREATE TABLE grid_edits (id INTEGER PRIMARY KEY, v VARCHAR)")
        .await
        .unwrap();
    server
        .run_sql("INSERT INTO grid_edits VALUES (1, 'old one'), (2, 'old two')")
        .await
        .unwrap();
    server.referee.release().unwrap();
    let governed = open_writable("duckdb", server.options.clone()).await;
    let columns = governed
        .guard
        .fetch_columns_controlled(None, "grid_edits", &control())
        .await
        .unwrap();
    let names = columns.iter().map(|column| column.name.clone()).collect::<Vec<_>>();
    let target = SaveTarget {
        driver_id: "duckdb",
        schema: None,
        table: "grid_edits",
        columns: &columns,
    };
    let changes = [
        CellChange {
            original_row: vec![Value::Int(1), Value::Text("old one".into())],
            column: 1,
            new_value: Value::Text("new one".into()),
        },
        CellChange {
            original_row: vec![Value::Int(2), Value::Text("old two".into())],
            column: 1,
            new_value: Value::Text("new two".into()),
        },
    ];
    let plan = plan_cell_saves(target, &names, &changes).unwrap();
    assert_eq!(plan.statements.len(), 2);
    governed
        .guard
        .execute_in_transaction_checked_controlled(&plan.statements, &plan.expect_one, &control())
        .await
        .unwrap();
    governed.close().await;
    assert_eq!(
        server
            .run_sql("SELECT string_agg(v, ',' ORDER BY id) FROM grid_edits")
            .await
            .unwrap(),
        "new one,new two"
    );
}

#[tokio::test]
async fn duckdb_workbook_null_is_refused_before_import() {
    let mut corpus = load_corpus("duckdb");
    corpus.cases.retain(|case| case.id == "enum");
    assert_eq!(corpus.cases.len(), 1);
    let server = duckdb::start("duckdb");
    let results = routes::run_routes(&server, &corpus, true).await;
    let import = results
        .iter()
        .find(|result| result.route == bookie_data_integrity::corpus::Route::ImportXlsx)
        .unwrap();
    assert!(
        matches!(&import.outcome, bookie_data_integrity::report::Outcome::Refused(errors) if errors.iter().any(|error| error.contains("ambiguous"))),
        "{import:?}"
    );
    judge_and_report(&corpus, &results).assert_clean();
}

#[tokio::test]
async fn duckdb_reads_match_the_engine_rendering() {
    let corpus = load_corpus("duckdb");
    let server = duckdb::start("duckdb");
    let results = runner::run_reads(&server, &corpus).await;
    judge_and_report(&corpus, &results).assert_clean();
}

#[tokio::test]
async fn duckdb_copy_export_import_and_edits_match_the_engine() {
    let corpus = load_corpus("duckdb");
    let server = duckdb::start("duckdb");
    let results = routes::run_routes(&server, &corpus, true).await;
    judge_and_report(&corpus, &results).assert_clean();
}

#[tokio::test]
async fn duckdb_bit_values_survive_reads_and_write_routes() {
    let mut corpus = load_corpus("duckdb");
    corpus.cases.retain(|case| case.id == "bit");
    assert_eq!(corpus.cases.len(), 1);
    let server = duckdb::start("duckdb");
    let reads = runner::run_reads(&server, &corpus).await;
    judge_and_report(&corpus, &reads).assert_clean();
    let routes = routes::run_routes(&server, &corpus, true).await;
    judge_and_report(&corpus, &routes).assert_clean();
}

#[tokio::test]
async fn duckdb_union_import_refuses_diagnostic_markers() {
    let mut corpus = load_corpus("duckdb");
    corpus.cases.retain(|case| case.id == "union");
    assert_eq!(corpus.cases.len(), 1);
    let server = duckdb::start("duckdb");
    let results = routes::run_routes(&server, &corpus, true).await;
    judge_and_report(&corpus, &results).assert_clean();
}

#[tokio::test]
async fn duckdb_json_reads_keep_exact_source_text() {
    let mut corpus = load_corpus("duckdb");
    corpus.cases.retain(|case| case.id == "json");
    assert_eq!(corpus.cases.len(), 1);
    let server = duckdb::start("duckdb");
    let reads = runner::run_reads(&server, &corpus).await;
    judge_and_report(&corpus, &reads).assert_clean();
}

#[tokio::test]
async fn duckdb_timetz_corpus_preserves_exact_values_across_routes() {
    let mut corpus = load_corpus("duckdb");
    corpus.cases.retain(|case| case.id == "timetz");
    assert_eq!(corpus.cases.len(), 1);
    let server = duckdb::start("duckdb");
    let reads = runner::run_reads(&server, &corpus).await;
    judge_and_report(&corpus, &reads).assert_clean();
    let routes = routes::run_routes(&server, &corpus, true).await;
    judge_and_report(&corpus, &routes).assert_clean();
}
