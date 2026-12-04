use super::*;
use std::sync::Arc;

use bookie_core::{ColumnInfo, QueryResult, Value};

fn rows(sql: &str) -> StatementOutcome {
    StatementOutcome {
        identity: super::super::StatementIdentity::default(),
        sql_preview: sql.into(),
        sql: sql.into(),
        elapsed_ms: 1,
        kind: StatementOutcomeKind::Rows(Vec::new()),
        pinned: false,
        detail: Default::default(),
    }
}

fn failed(sql: &str) -> StatementOutcome {
    StatementOutcome {
        kind: StatementOutcomeKind::Error("boom".into()),
        ..rows(sql)
    }
}

fn streamed(sql: &str, values: &[i64], terminal: super::super::stream_pages::StreamTerminal) -> StatementOutcome {
    let mut cache = super::super::stream_pages::StreamPageCache::default();
    let page = page(values);
    assert!(cache.append(0, page).is_ok());
    let result = cache.snapshot(terminal, None);
    StatementOutcome {
        kind: StatementOutcomeKind::Streamed(Box::new(result)),
        ..rows(sql)
    }
}

fn page(values: &[i64]) -> Arc<QueryResult> {
    Arc::new(QueryResult {
        columns: vec![ColumnInfo {
            name: "id".into(),
            data_type: "INTEGER".into(),
            nullable: false,
            primary_key: true,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        }],
        rows: values.iter().map(|value| vec![Value::Int(*value)]).collect(),
        truncated: false,
    })
}

fn wide_streamed(sql: &str, byte: u8) -> (StatementOutcome, std::sync::Weak<QueryResult>) {
    let mut result = page(&[]).as_ref().clone();
    result.rows = vec![vec![Value::Bytes(vec![byte; 8 * 1024 * 1024])]].into();
    let result = Arc::new(result);
    let weak = Arc::downgrade(&result);
    let mut cache = super::super::stream_pages::StreamPageCache::default();
    cache.append(0, result.clone()).expect("append wide page");
    let snapshot = cache.snapshot(super::super::stream_pages::StreamTerminal::Complete, None);
    drop(cache);
    drop(result);
    (
        StatementOutcome {
            kind: StatementOutcomeKind::Streamed(Box::new(snapshot)),
            ..rows(sql)
        },
        weak,
    )
}

#[test]
fn nothing_is_pinned_until_asked() {
    let mut pins = PinnedResults::default();
    let shown = pins.show(vec![rows("SELECT 1")]);
    assert_eq!(shown.len(), 1);
    assert!(!pins.is_pinned());
    assert!(pins.has_results());
}

#[test]
fn live_stream_display_lists_do_not_clone_the_page_payload() {
    let mut cache = super::super::stream_pages::StreamPageCache::default();
    let page = page(&[1]);
    cache.append(0, page.clone()).unwrap();
    let outcome = StatementOutcome {
        kind: StatementOutcomeKind::Streamed(Box::new(
            cache.snapshot(super::super::stream_pages::StreamTerminal::Loading, None),
        )),
        ..rows("SELECT 1")
    };
    let page_owners_before = Arc::strong_count(&page);
    let mut pins = PinnedResults::default();

    pins.set_latest(outcome);
    assert_eq!(Arc::strong_count(&page), page_owners_before);
    assert_eq!(pins.latest().len(), 1);
    assert!(!pins.has_results());

    let displayed = pins.displayed();
    assert_eq!(Arc::strong_count(&page), page_owners_before);
    drop(displayed);

    assert_eq!(Arc::strong_count(&page), page_owners_before);
}

#[test]
fn pinned_results_stay_ahead_of_the_next_run() {
    let mut pins = PinnedResults::default();
    pins.show(vec![rows("SELECT 1"), failed("SELECT x")]);
    assert_eq!(pins.pin_last(), 1);

    let shown = pins.show(vec![rows("SELECT 2")]);

    assert_eq!(shown.len(), 2);
    assert!(shown[0].pinned);
    assert_eq!(shown[0].sql_preview, "SELECT 1");
    assert!(!shown[1].pinned);
}

#[test]
fn a_pinned_resident_page_survives_result_replacement_until_unpinned() {
    let (outcome, page) = wide_streamed("SELECT payload FROM items", 9);
    let mut pins = PinnedResults::default();
    drop(pins.show(vec![outcome]));
    assert!(page.upgrade().is_some());

    assert_eq!(pins.pin_last(), 1);
    drop(pins.show(vec![rows("SELECT 2")]));
    assert!(page.upgrade().is_some());

    drop(pins.unpin_all());
    assert!(page.upgrade().is_none());
}

#[test]
#[ignore = "app-server isolated regression"]
fn a_pinned_spooled_page_reloads_without_retaining_its_payload() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let spool = bookie_app_services::stream_result_spool::StreamResultSpoolManager::default()
        .create()
        .unwrap();
    let mut cache = super::super::stream_pages::StreamPageCache::default();
    let first_page = page(&[1]);
    let first_page_weak = Arc::downgrade(&first_page);
    let columns = first_page.columns.clone();
    runtime.block_on(spool.append_page(0, first_page.clone())).unwrap();
    assert!(cache.append(0, first_page.clone()).is_ok());
    drop(first_page);

    let first_result = cache.snapshot_with_spool(
        super::super::stream_pages::StreamTerminal::Complete,
        None,
        0,
        Some(spool.clone()),
    );
    assert!(first_page_weak.upgrade().is_none());

    let first_outcome = StatementOutcome {
        kind: StatementOutcomeKind::Streamed(Box::new(first_result)),
        ..rows("SELECT 1")
    };
    let mut pins = PinnedResults::default();
    let first_render = pins.show(vec![first_outcome]);
    assert_eq!(pins.pin_last(), 1);
    drop(first_render);

    let next_render = pins.show(vec![streamed(
        "SELECT 2",
        &[2],
        super::super::stream_pages::StreamTerminal::Complete,
    )]);
    assert!(first_page_weak.upgrade().is_none());
    let reloaded_page = runtime.block_on(spool.load_page(0, columns)).unwrap();
    assert_eq!(reloaded_page.rows, vec![vec![Value::Int(1)]]);
    drop(next_render);

    drop(pins.unpin_all());

    assert!(first_page_weak.upgrade().is_none());
}

#[test]
fn pinning_keeps_the_statement_identity_used_by_local_result_settings() {
    let identity = super::super::StatementIdentity {
        statement_index: 2,
        digest: [9; 32],
    };
    let mut outcome = rows("SELECT 1");
    outcome.identity = identity;
    let mut pins = PinnedResults::default();
    pins.show(vec![outcome]);

    assert_eq!(pins.pin_last(), 1);
    assert_eq!(pins.pins[0].identity, identity);
}

#[test]
fn failed_statements_are_not_pinned() {
    let mut pins = PinnedResults::default();
    pins.show(vec![failed("SELECT x")]);
    assert!(!pins.has_results());
    assert_eq!(pins.pin_last(), 0);
}

#[test]
fn an_empty_streamed_result_can_be_pinned_without_losing_its_metadata() {
    let mut pins = PinnedResults::default();
    pins.show(vec![streamed(
        "SELECT id FROM empty_table",
        &[],
        super::super::stream_pages::StreamTerminal::Complete,
    )]);

    assert!(pins.has_results());
    assert_eq!(pins.pin_last(), 1);

    let shown = pins.show(vec![rows("SELECT 2")]);
    assert_eq!(shown.len(), 2);
    let pinned = &shown[0];
    assert!(pinned.pinned);
    let StatementOutcomeKind::Streamed(result) = &pinned.kind else {
        panic!("streamed result should remain streamed when pinned");
    };
    assert_eq!(result.total_rows, 0);
    assert_eq!(result.pages.len(), 1);
    assert_eq!(result.pages[0].upgrade().unwrap().columns[0].name, "id");
    assert_eq!(shown[1].sql_preview, "SELECT 2");
}

#[test]
fn a_stream_with_prior_pages_remains_pinnable_after_a_later_fetch_failure() {
    let mut pins = PinnedResults::default();
    pins.show(vec![streamed(
        "SELECT id FROM items",
        &[7],
        super::super::stream_pages::StreamTerminal::Failed("fetch failed".into()),
    )]);

    assert!(pins.has_results());
    assert_eq!(pins.pin_last(), 1);
    let StatementOutcomeKind::Streamed(result) = &pins.pins[0].kind else {
        panic!("streamed result should remain streamed when pinned");
    };
    assert!(matches!(
        result.terminal,
        super::super::stream_pages::StreamTerminal::Failed(_)
    ));
    assert_eq!(result.pages[0].upgrade().unwrap().rows[0][0], Value::Int(7));
}

#[test]
fn the_oldest_pins_are_dropped_past_the_limit() {
    let mut pins = PinnedResults::default();
    for index in 0..=MAX_PINNED {
        pins.show(vec![rows(&format!("SELECT {index}"))]);
        pins.pin_last();
    }
    assert_eq!(pins.count(), MAX_PINNED);
    let shown = pins.show(Vec::new());
    assert_eq!(shown[0].sql_preview, "SELECT 1");
}

#[test]
#[ignore = "app-server isolated regression"]
fn evicting_old_stream_pins_releases_their_pages_and_unpin_releases_the_rest() {
    let mut pins = PinnedResults::default();
    let mut pages = Vec::new();
    for index in 0..=MAX_PINNED {
        let result = page(&[index as i64]);
        pages.push(Arc::downgrade(&result));
        let mut cache = super::super::stream_pages::StreamPageCache::default();
        cache.append(0, result).expect("append streamed page");
        let outcome = StatementOutcome {
            kind: StatementOutcomeKind::Streamed(Box::new(
                cache.snapshot(super::super::stream_pages::StreamTerminal::Complete, None),
            )),
            ..rows(&format!("SELECT {index}"))
        };

        pins.show(vec![outcome]);
        pins.pin_last();
    }

    assert!(pages[0].upgrade().is_none());
    assert!(pages[1..].iter().all(|page| page.upgrade().is_some()));

    let latest = pins.unpin_all();

    assert!(pages[..MAX_PINNED].iter().all(|page| page.upgrade().is_none()));
    assert!(pages[MAX_PINNED].upgrade().is_some());
    drop(latest);
    assert!(pages[MAX_PINNED].upgrade().is_some());

    pins.show(vec![rows("SELECT after")]);

    assert!(pages.iter().all(|page| page.upgrade().is_none()));
}

#[test]
#[ignore = "app-server isolated regression"]
fn closing_one_of_two_editors_releases_only_its_pinned_and_active_stream_pages() {
    let mut editors = Vec::new();
    let mut page_owners = Vec::new();
    for index in 0..2 {
        let mut editor = PinnedResults::default();
        let (pinned, pinned_page) = wide_streamed(&format!("SELECT pinned_{index}"), index);
        editor.show(vec![pinned]);
        assert_eq!(editor.pin_last(), 1);

        let (active, active_page) = wide_streamed(&format!("SELECT active_{index}"), index + 2);
        let shown = editor.show(vec![active]);
        drop(shown);

        page_owners.push((pinned_page, active_page));
        editors.push(editor);
    }

    assert!(
        page_owners
            .iter()
            .flat_map(|(pinned, active)| [pinned, active])
            .all(|page| page.upgrade().is_some())
    );

    drop(editors.remove(0));

    assert!(page_owners[0].0.upgrade().is_none());
    assert!(page_owners[0].1.upgrade().is_none());
    assert!(page_owners[1].0.upgrade().is_some());
    assert!(page_owners[1].1.upgrade().is_some());

    drop(editors);

    assert!(
        page_owners
            .iter()
            .flat_map(|(pinned, active)| [pinned, active])
            .all(|page| page.upgrade().is_none())
    );
}

#[test]
fn unpinning_returns_the_latest_run_alone() {
    let mut pins = PinnedResults::default();
    pins.show(vec![rows("SELECT 1")]);
    pins.pin_last();
    pins.show(vec![rows("SELECT 2")]);

    let remaining = pins.unpin_all();

    assert!(!pins.is_pinned());
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].sql_preview, "SELECT 2");
}

#[test]
fn a_stream_still_loading_is_not_pinned() {
    let mut pins = PinnedResults::default();
    pins.show(vec![streamed(
        "SELECT id FROM items",
        &[1],
        super::super::stream_pages::StreamTerminal::Loading,
    )]);

    assert!(!pins.has_results());
    assert_eq!(pins.pin_last(), 0);
}

#[test]
fn a_result_that_is_not_rendered_is_reported_as_pinned() {
    assert_eq!(with_pending_note("A".into(), true), "A");
    assert_eq!(
        with_pending_note("A".into(), false),
        "A · Pinned; it shows when the running query finishes"
    );
}
