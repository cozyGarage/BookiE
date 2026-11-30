use std::path::Path;

use bookie_app_services::er_diagram::{SchemaDiagram, TableRead};
use bookie_core::{ColumnInfo, ForeignKeyInfo};

use super::{DiagramFormat, EXPORT_CANCELLED, EXPORT_RUNNING, diagram_text, format_for_path, write_new_file};

fn column(name: &str, primary_key: bool) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: "integer".into(),
        nullable: !primary_key,
        primary_key,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        enum_type: None,
        domain_type: None,
    }
}

fn diagram() -> SchemaDiagram {
    SchemaDiagram::build(vec![
        TableRead {
            schema: None,
            name: "customers".into(),
            columns: vec![column("id", true)],
            foreign_keys: Vec::new(),
        },
        TableRead {
            schema: None,
            name: "orders".into(),
            columns: vec![column("id", true), column("customer_id", false)],
            foreign_keys: vec![ForeignKeyInfo {
                name: "orders_customer".into(),
                columns: vec!["customer_id".into()],
                ref_schema: None,
                ref_table: "customers".into(),
                ref_columns: vec!["id".into()],
                on_delete: None,
                on_update: None,
            }],
        },
    ])
}

#[test]
fn the_extension_picks_the_format() {
    assert_eq!(format_for_path(Path::new("a.mmd")), Some(DiagramFormat::Mermaid));
    assert_eq!(format_for_path(Path::new("a.MERMAID")), Some(DiagramFormat::Mermaid));
    assert_eq!(format_for_path(Path::new("a.dbml")), Some(DiagramFormat::Dbml));
    assert_eq!(format_for_path(Path::new("a.png")), None);
    assert_eq!(format_for_path(Path::new("noextension")), None);
}

#[test]
fn cancelled_diagram_output_is_not_published_and_existing_files_are_preserved() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("diagram.mmd");
    let cancelled = std::sync::atomic::AtomicU8::new(EXPORT_CANCELLED);
    assert!(write_new_file(&path, "partial", &cancelled).is_err());
    assert!(!path.exists());
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    std::fs::write(&path, "existing").unwrap();
    let running = std::sync::atomic::AtomicU8::new(EXPORT_RUNNING);
    assert!(write_new_file(&path, "replacement", &running).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "existing");
}

#[gpui::test]
fn cancellation_after_publication_starts_does_not_claim_success(cx: &mut gpui::TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    view.update(cx, |view, cx| {
        view.open_schema_diagram_bar(cx);
        view.search.diagram.export_phase = Some(std::sync::Arc::new(std::sync::atomic::AtomicU8::new(
            super::EXPORT_PUBLISHING,
        )));
        view.close_schema_diagram_export();
        assert!(view.search.diagram.open);
        assert!(view.status.contains("can no longer be canceled"));
    });
}

#[test]
fn each_format_renders_its_tables_and_the_relation() {
    let mermaid = diagram_text(DiagramFormat::Mermaid, &diagram());
    assert!(mermaid.starts_with("erDiagram"), "{mermaid}");
    assert!(
        mermaid.contains("customers") && mermaid.contains("orders_customer"),
        "{mermaid}"
    );
    let dbml = diagram_text(DiagramFormat::Dbml, &diagram());
    assert!(
        dbml.contains("Table customers") || dbml.contains("Table \"customers\""),
        "{dbml}"
    );
    assert!(dbml.contains("Ref"), "{dbml}");
}

/// A live session over the scripted driver with one table, `orders`, whose
/// column read is `columns_reply`.
fn scripted_live(columns_reply: bookie_app_services::scripted_driver::Reply) -> std::sync::Arc<bookie_gpui::live::LiveSession> {
    use bookie_app_services::scripted_driver::{Script, ScriptedDriver};
    use std::sync::Arc;
    let script = Script::new();
    script.set_tables(vec![bookie_core::TableInfo {
        schema: None,
        name: "orders".into(),
    }]);
    script.on("COLUMNS", columns_reply);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let mut registry = bookie_core::DriverRegistry::new();
    registry.register(Arc::new(ScriptedDriver(script)));
    let sessions = bookie_app_services::read_session_store::ReadSessionStore::new(
        Arc::new(registry),
        Arc::new(bookie_app_services::database_service::DatabaseService::new_isolated()),
    );
    let control = bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(10));
    let opened = runtime
        .block_on(sessions.open_scripted_for_tests(&control))
        .expect("scripted session");
    bookie_gpui::live::LiveSession::from_store(runtime, sessions, opened)
}

fn export_diagram_to(
    view: &gpui::Entity<crate::GridView>,
    cx: &mut gpui::VisualTestContext,
    live: &std::sync::Arc<bookie_gpui::live::LiveSession>,
    path: &Path,
) {
    view.update(cx, |view, cx| {
        view.live = Some(live.clone());
        view.open_schema_diagram_bar(cx);
        let input = view.search.diagram.input.clone().expect("export input");
        input.update(cx, |input, cx| input.set_content(&path.display().to_string(), cx));
        view.write_schema_diagram(cx);
    });
}

fn id_rows() -> bookie_app_services::scripted_driver::Reply {
    bookie_app_services::scripted_driver::Reply::Rows {
        columns: vec!["id".into()],
        rows: Vec::new(),
    }
}

#[gpui::test]
fn cancelling_a_diagram_export_whose_schema_read_waits_writes_nothing_and_a_later_export_works(
    cx: &mut gpui::TestAppContext,
) {
    use bookie_app_services::scripted_driver::Reply;
    let gate = std::sync::Arc::new(tokio::sync::Notify::new());
    let live = scripted_live(Reply::AfterGate(gate.clone(), Box::new(id_rows())));
    let directory = tempfile::tempdir().unwrap();
    let cancelled = directory.path().join("cancelled.mmd");
    let later = directory.path().join("later.mmd");
    let (view, cx) = crate::ui_tests::open(cx);

    export_diagram_to(&view, cx, &live, &cancelled);
    view.update(cx, |view, _| view.close_schema_diagram_export());
    gate.notify_one();
    cx.run_until_parked();

    assert!(!cancelled.exists(), "a cancelled export publishes nothing");
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Canceled the diagram export");
        assert!(view.search.diagram.export_phase.is_none());
    });

    export_diagram_to(&view, cx, &live, &later);
    cx.run_until_parked();

    assert!(later.exists(), "the next export still writes its file");
}

#[gpui::test]
fn a_diagram_export_whose_write_fails_after_the_read_reports_the_failure(cx: &mut gpui::TestAppContext) {
    let live = scripted_live(id_rows());
    let directory = tempfile::tempdir().unwrap();
    let unwritable = directory.path().join("missing-directory").join("diagram.mmd");
    let (view, cx) = crate::ui_tests::open(cx);

    export_diagram_to(&view, cx, &live, &unwritable);
    cx.run_until_parked();

    assert!(!unwritable.exists());
    view.read_with(cx, |view, _| {
        assert!(
            view.status.starts_with("Could not export the diagram:"),
            "{}",
            view.status
        );
        assert!(view.search.diagram.export_phase.is_none(), "the export is no longer running");
    });
}
