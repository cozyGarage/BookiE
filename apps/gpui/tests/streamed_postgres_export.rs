#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_app_services::interactive_session::CursorStreamTerminal;
use bookie_core::export::{CsvOptions, ResultExport, ResultFormat, write_paged_file_no_replace};
use bookie_core::{OperationControl, Value};
use bookie_gpui::live::{LiveSession, Origin};
use bookie_gpui::source::ResultSource;
use bookie_gpui::streamed_source::StreamedSource;
use bookie_results::stream_page_cache::StreamTerminal;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

#[test]
#[ignore = "requires disposable loopback PostgreSQL, set SMOKE_PG_*"]
fn saved_postgres_stream_exports_original_rows_after_disconnect() {
    let mut saved = bookie_app_services::scripted_driver::saved_connection();
    saved.driver_id = "postgres".into();
    saved.host = "127.0.0.1".into();
    saved.port = std::env::var("SMOKE_PG_PORT").unwrap().parse().unwrap();
    saved.database = "postgres".into();
    saved.username = "postgres".into();
    let profile = if option_env!("BOOKIE_PROFILE") == Some("development") {
        "bookie-devel"
    } else {
        "bookie"
    };
    let config = bookie_app_services::isolated_test_state_dir()
        .unwrap()
        .join("config")
        .join(profile);
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("connections.json"),
        serde_json::to_vec(&serde_json::json!({"version": 2, "connections": [saved]})).unwrap(),
    )
    .unwrap();
    let live = LiveSession::open(&Origin::Saved(saved.id.to_string())).unwrap();
    let spool = StreamedSource::create_spool().unwrap();
    let sql = "SELECT i, round(i::numeric / 100, 2) AS decimal_value FROM generate_series(1, 150000) AS i ORDER BY i DESC LIMIT $1 OFFSET 3";
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    let params = [Value::Int(100_005)];
    let mut source = None;
    let result = live
        .run_editor_stream(sql, &params, None, &spool, &control, |index, page| {
            let stream = source.get_or_insert_with(|| {
                Arc::new(StreamedSource::new(
                    sql.into(),
                    page.page.result.columns.clone(),
                    spool.clone(),
                ))
            });
            stream.append(index, page).unwrap();
            if index == 0 {
                assert!(stream.is_receiving());
                assert_eq!(stream.row(0)[0], Value::Int(149_997));
            }
            std::future::ready(true)
        })
        .unwrap();
    assert!(
        matches!(result.terminal, CursorStreamTerminal::Complete),
        "{:?}",
        result.terminal
    );
    let source = source.unwrap();
    source.finish(StreamTerminal::Complete);
    assert_eq!(source.total(), 100_005);
    assert_eq!(source.complete_spool().map(|(_, _, rows)| rows), Some(100_005));
    assert_eq!(source.row(100_004)[0], Value::Int(49_993));
    drop(live);
    assert_exact_csv(source);
}

fn assert_exact_csv(source: Arc<StreamedSource>) {
    let output = tempfile::tempdir().unwrap();
    let path = output.path().join("stream.csv");
    let destination = path.clone();
    bookie_app_services::service_runtime::block_on(bookie_app_services::export_pages::export_with_async_pages(
        move |run| {
            let (_, schema, rows) = source.complete_spool().unwrap();
            let csv = CsvOptions::default();
            let export = ResultExport {
                format: ResultFormat::Csv,
                csv: &csv,
                sql: None,
            };
            let cancel = CancellationToken::new();
            let pages = source.saved_export_pages(run, cancel.clone()).unwrap();
            write_paged_file_no_replace(
                &destination,
                schema,
                rows,
                &export,
                pages,
                || cancel.is_cancelled(),
                |_| {},
            )
            .map_err(|error| error.to_string())
        },
    ))
    .unwrap();

    let content = std::fs::read_to_string(path).unwrap();
    let mut lines = content.lines();
    assert_eq!(lines.next(), Some("i,decimal_value"));
    for expected in (49_993..=149_997).rev() {
        let line = format!("{expected},{}.{:02}", expected / 100, expected % 100);
        assert_eq!(lines.next(), Some(line.as_str()));
    }
    assert_eq!(lines.next(), None);
}
