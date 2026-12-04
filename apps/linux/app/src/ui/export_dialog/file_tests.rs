use super::*;

#[derive(Clone, Default)]
struct Capture(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn cleanup_warning_keeps_source_payloads_out_of_logs_and_preserves_the_primary_error() {
    let capture = Capture::default();
    let writer = capture.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let outcome = finish_pages(
        Err(ExportError::Source("primary-private-marker".into())),
        Err(ExportError::Source("cleanup-private-marker".into())),
    );
    assert!(matches!(outcome, Err(ExportError::Source(message)) if message == "primary-private-marker"));
    let output = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    assert!(!output.contains("private-marker"));
    assert!(output.contains("cleanup failed"));
}

fn job(path: std::path::PathBuf, source: JobSource) -> ExportJob {
    ExportJob {
        path,
        source,
        retained_page: None,
        format: super::super::ExportFormat::Csv,
        options: CsvOptions::default(),
        driver_id: "postgres".into(),
        schema: None,
        table: "t".into(),
        row_limit: None,
    }
}

#[test]
fn current_page_export_keeps_its_budget_lease_until_the_write_finishes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("result.csv");
    let result = Arc::new(bookie_core::QueryResult {
        columns: vec![bookie_core::ColumnInfo {
            name: "value".into(),
            data_type: "text".into(),
            nullable: true,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        }],
        rows: vec![vec![bookie_core::Value::Text("retained".into())]].into(),
        truncated: false,
    });
    let budget = bookie_results::stream_page_budget::StreamPageBudget::new(result.estimated_row_bytes());
    let lease = budget.retain(&result).unwrap();
    let job = ExportJob {
        path: path.clone(),
        source: JobSource::Loaded(result.clone()),
        retained_page: Some(super::super::StreamExportPage { result, _lease: lease }),
        format: super::super::ExportFormat::Csv,
        options: CsvOptions::default(),
        driver_id: "sqlite".into(),
        schema: None,
        table: "t".into(),
        row_limit: None,
    };

    assert!(budget.used_bytes() > 0);
    write_export(job, &CancellationToken::new(), &AtomicUsize::new(0)).unwrap();
    assert_eq!(budget.used_bytes(), 0);
}

#[test]
fn an_unverified_paged_export_never_opens_its_source_or_replaces_a_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("saved.csv");
    std::fs::write(&path, "existing export").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let opened = calls.clone();
    let source = JobSource::Paged {
        mode: super::super::PagedExportMode::FullTable,
        columns: Vec::new(),
        total: None,
        open: Arc::new(move |_| {
            opened.fetch_add(1, Ordering::SeqCst);
            super::super::PageFetcher::new(|| Ok(None), || Ok(()))
        }),
    };
    let outcome = write_export(
        job(path.clone(), source),
        &CancellationToken::new(),
        &AtomicUsize::new(0),
    );
    assert!(matches!(outcome, Err(ExportError::Source(_))));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "existing export");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn a_loaded_result_still_exports_successfully() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("result.csv");
    let source = JobSource::Loaded(Arc::new(bookie_core::QueryResult {
        columns: vec![bookie_core::ColumnInfo {
            name: "label".into(),
            data_type: "text".into(),
            nullable: true,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        }],
        rows: vec![vec![bookie_core::Value::Text("hello, export".into())]].into(),
        truncated: false,
    }));
    write_export(
        job(path.clone(), source),
        &CancellationToken::new(),
        &AtomicUsize::new(0),
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "label\n\"hello, export\"\n");
}

#[test]
fn a_guarded_query_export_finishes_its_source_before_publishing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("query.csv");
    std::fs::write(&path, "previous export").unwrap();
    let destination = path.clone();
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let finished_source = finished.clone();
    let source = JobSource::Paged {
        mode: super::super::PagedExportMode::StoredQuery,
        columns: vec![bookie_core::ColumnInfo {
            name: "id".into(),
            data_type: "BIGINT".into(),
            nullable: false,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        }],
        total: None,
        open: Arc::new(move |_| {
            let mut sent = false;
            let finished = finished_source.clone();
            let destination = destination.clone();
            super::super::PageFetcher::new(
                move || {
                    if sent {
                        return Ok(None);
                    }
                    sent = true;
                    Ok(Some(vec![vec![bookie_core::Value::Int(42)]]))
                },
                move || {
                    assert_eq!(std::fs::read_to_string(destination).unwrap(), "previous export");
                    finished.store(true, Ordering::SeqCst);
                    Ok(())
                },
            )
        }),
    };

    write_export(
        job(path.clone(), source),
        &CancellationToken::new(),
        &AtomicUsize::new(0),
    )
    .unwrap();

    assert!(finished.load(Ordering::SeqCst));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "id\n42\n");
}

#[test]
fn cleanup_failure_keeps_the_previous_export_for_query_and_snapshot_sources() {
    use super::super::PagedExportMode::{SnapshotTable, StoredQuery};

    for (mode, limit) in [
        (StoredQuery, None),
        (StoredQuery, Some(1)),
        (SnapshotTable, None),
        (SnapshotTable, Some(0)),
        (SnapshotTable, Some(1)),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("query.csv");
        std::fs::write(&path, "previous export").unwrap();
        let finishes = Arc::new(AtomicUsize::new(0));
        let source_finishes = finishes.clone();
        let source = JobSource::Paged {
            mode,
            columns: numbered_result(1).columns.clone(),
            total: Some(1),
            open: Arc::new(move |_| {
                let mut sent = false;
                let finishes = source_finishes.clone();
                super::super::PageFetcher::new(
                    move || {
                        if sent {
                            return Ok(None);
                        }
                        sent = true;
                        Ok(Some(vec![vec![bookie_core::Value::Int(42)]]))
                    },
                    move || {
                        finishes.fetch_add(1, Ordering::SeqCst);
                        Err(ExportError::Source("cleanup failed".into()))
                    },
                )
            }),
        };
        let mut export = job(path.clone(), source);
        export.row_limit = limit;

        let result = write_export(export, &CancellationToken::new(), &AtomicUsize::new(0));
        assert!(matches!(result, Err(ExportError::Source(_))));
        assert_eq!(finishes.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "previous export");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

#[test]
fn a_cancelled_guarded_query_export_still_finishes_its_source() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("query.csv");
    let cancel = CancellationToken::new();
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let finished_source = finished.clone();
    let source = JobSource::Paged {
        mode: super::super::PagedExportMode::StoredQuery,
        columns: vec![bookie_core::ColumnInfo {
            name: "id".into(),
            data_type: "BIGINT".into(),
            nullable: false,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        }],
        total: None,
        open: Arc::new(move |cancel| {
            let finished = finished_source.clone();
            let mut sent = false;
            super::super::PageFetcher::new(
                move || {
                    if sent {
                        return Ok(None);
                    }
                    sent = true;
                    cancel.cancel();
                    Ok(Some(vec![vec![bookie_core::Value::Int(42)]]))
                },
                move || {
                    finished.store(true, Ordering::SeqCst);
                    Ok(())
                },
            )
        }),
    };
    let rows = Arc::new(AtomicUsize::new(0));
    let rows_written = rows.clone();
    let outcome = write_export(job(path.clone(), source), &cancel, &rows);
    assert!(matches!(outcome, Err(ExportError::Cancelled)));
    assert!(finished.load(Ordering::SeqCst));
    assert_eq!(rows_written.load(Ordering::SeqCst), 0);
    assert!(!path.exists());
}

#[test]
fn a_failed_guarded_query_export_finishes_its_source_and_keeps_the_source_error() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("query.csv");
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let finished_source = finished.clone();
    let source = JobSource::Paged {
        mode: super::super::PagedExportMode::StoredQuery,
        columns: Vec::new(),
        total: None,
        open: Arc::new(move |_| {
            let finished = finished_source.clone();
            super::super::PageFetcher::new(
                || Err(ExportError::Source("source page failed".into())),
                move || {
                    finished.store(true, Ordering::SeqCst);
                    Ok(())
                },
            )
        }),
    };

    let outcome = write_export(
        job(path.clone(), source),
        &CancellationToken::new(),
        &AtomicUsize::new(0),
    );

    assert!(matches!(outcome, Err(ExportError::Source(message)) if message == "source page failed"));
    assert!(finished.load(Ordering::SeqCst));
    assert!(!path.exists());
}

fn numbered_result(rows: i64) -> Arc<bookie_core::QueryResult> {
    Arc::new(bookie_core::QueryResult {
        columns: vec![bookie_core::ColumnInfo {
            name: "n".into(),
            data_type: "integer".into(),
            nullable: true,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        }],
        rows: (1..=rows)
            .map(|n| vec![bookie_core::Value::Int(n)])
            .collect::<Vec<_>>()
            .into(),
        truncated: false,
    })
}

fn limited(path: &std::path::Path, source: JobSource, limit: usize) -> Result<bool, ExportError> {
    let mut limited = job(path.to_path_buf(), source);
    limited.row_limit = Some(limit);
    write_export(limited, &CancellationToken::new(), &AtomicUsize::new(0))
}

#[test]
fn a_row_limit_cuts_a_loaded_export_and_reports_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("limited.csv");
    assert!(limited(&path, JobSource::Loaded(numbered_result(5)), 2).unwrap());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap().lines().collect::<Vec<_>>(),
        ["n", "1", "2"]
    );
    assert!(!limited(&path, JobSource::Loaded(numbered_result(2)), 2).unwrap());
}

#[test]
fn a_row_limit_stops_a_paged_export_without_reading_the_rest() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("paged.csv");
    let fetched = Arc::new(AtomicUsize::new(0));
    let counter = fetched.clone();
    let source = JobSource::Paged {
        mode: super::super::PagedExportMode::StoredQuery,
        columns: numbered_result(1).columns.clone(),
        total: Some(9),
        open: Arc::new(move |_| {
            let counter = counter.clone();
            super::super::PageFetcher::new(
                move || {
                    let page = counter.fetch_add(1, Ordering::SeqCst) as i64;
                    Ok((page < 3).then(|| (0..3).map(|n| vec![bookie_core::Value::Int(page * 3 + n)]).collect()))
                },
                || Ok(()),
            )
        }),
    };
    assert!(limited(&path, source, 4).unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 5);
    assert_eq!(fetched.load(Ordering::SeqCst), 2);
}
