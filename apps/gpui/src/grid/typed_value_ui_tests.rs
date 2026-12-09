use std::sync::Arc;
use std::time::Instant;

use bookie_app_services::interactive_session::{RetainedCursorPage, spool_retained_page};
use bookie_core::Value;
use bookie_gpui::model::{Cell, ColumnMeta, Diff, FindResult, Predicate};
use bookie_gpui::source::ResultSource;
use bookie_gpui::streamed_source::StreamedSource;
use bookie_results::stream_page_cache::StreamTerminal;
use bookie_results::stream_result_spool::StreamResultSpoolManager;
use gpui::TestAppContext;
use tokio_util::sync::CancellationToken;

use crate::ui_tests::test_kit::add_rooted_grid;
use crate::{GridView, text_input};

struct TypedSource {
    row: Vec<Value>,
    columns: Vec<ColumnMeta>,
}

impl TypedSource {
    fn new(row: Vec<Value>) -> Self {
        let columns = (0..row.len())
            .map(|index| ColumnMeta {
                name: format!("value_{index}"),
                width: 160.0,
                numeric: false,
                data_type: String::new(),
                primary_key: false,
            })
            .collect();
        Self { row, columns }
    }
}

impl ResultSource for TypedSource {
    fn columns(&self) -> &[ColumnMeta] {
        &self.columns
    }

    fn total(&self) -> u64 {
        1
    }

    fn row(&self, index: u64) -> Vec<Cell> {
        if index == 0 { self.row.clone() } else { Vec::new() }
    }

    fn find(&self, _: &str, _: usize, _: &CancellationToken) -> Result<FindResult, &'static str> {
        Err("not used by this test source")
    }

    fn filter(&self, _: &Predicate, _: &CancellationToken) -> Result<Vec<u32>, &'static str> {
        Err("not used by this test source")
    }

    fn compare(&self, _: bool, _: &CancellationToken) -> Result<Diff, &'static str> {
        Err("not used by this test source")
    }
}

#[gpui::test]
fn selection_and_copy_keep_every_core_value_variant(cx: &mut TestAppContext) {
    use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};

    let values = vec![
        Value::Null,
        Value::Bool(true),
        Value::Int(i64::MAX),
        Value::Float(0.1 + 0.2),
        Value::Text("text α".into()),
        Value::Bytes(vec![0, 255]),
        Value::TextBytes(vec![0xff]),
        Value::Date(NaiveDate::from_ymd_opt(9999, 12, 31).expect("date")),
        Value::Time(NaiveTime::from_hms_micro_opt(23, 59, 59, 123456).expect("time")),
        Value::DateTime(
            NaiveDate::from_ymd_opt(9999, 12, 31)
                .expect("date")
                .and_hms_micro_opt(23, 59, 59, 123456)
                .expect("datetime"),
        ),
        Value::TimestampTz(Utc.with_ymd_and_hms(10000, 1, 1, 12, 0, 0).single().expect("timestamp")),
        Value::Decimal("12345678901234567890.12345678".parse().expect("decimal")),
        Value::Uuid("67e55044-10b1-426f-9247-bb680e5fe0c8".parse().expect("UUID")),
        Value::Json(Box::new(serde_json::json!({"n": 1, "text": "α"}))),
        Value::JsonText("{\"duplicate\": 1,  \"duplicate\":2}".into()),
        Value::Undecodable("numeric(40,20)".into()),
    ];
    let source = Arc::new(TypedSource::new(values.clone()));
    let columns = source.columns.clone();
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(source, Instant::now(), window, cx));

    view.update(cx, |view, cx| {
        view.click_row(0, false, cx);
        assert_eq!(
            view.selected_rows(view.grid(cx).selection.expect("selected row"), cx),
            vec![values.clone()]
        );
        view.copy_selection(false, cx);
    });
    cx.run_until_parked();

    let (copied, metadata) = cx.update(|_, cx| {
        cx.read_from_clipboard()
            .map(|item| (item.text(), item.metadata().cloned()))
            .unwrap_or_default()
    });
    let expected = bookie_app_services::result_copy::tsv(
        &bookie_gpui::core_bridge::column_infos_for(&columns),
        std::slice::from_ref(&values),
        false,
    );
    assert_eq!(copied.as_deref(), Some(expected.as_str()));
    let expected_grid = values
        .iter()
        .map(bookie_core::export::value_to_text)
        .collect::<Vec<_>>();
    let parsed = bookie_app_services::clipboard_grid::parse_grid_clipboard(
        copied.as_deref().unwrap_or_default(),
        metadata.as_deref(),
    );
    assert_eq!(parsed, vec![expected_grid]);
}

#[gpui::test]
fn truncated_result_keeps_undecodable_value_and_warning_visible(cx: &mut TestAppContext) {
    let spool = StreamResultSpoolManager::default().create().expect("spool");
    let columns = bookie_gpui::core_bridge::column_infos();
    let mut row = bookie_gpui::model::row_at(0);
    row[0] = Value::Undecodable("vendor type".into());
    let result = Arc::new(bookie_core::QueryResult {
        columns: columns.clone(),
        rows: vec![row, bookie_gpui::model::row_at(1)].into(),
        truncated: true,
    });
    let lease = spool.page_budget().retain(&result).expect("page lease");
    let page = bookie_app_services::service_runtime::block_on(async {
        Ok::<_, String>(
            spool_retained_page(
                &spool,
                0,
                RetainedCursorPage {
                    result,
                    lease,
                    messages: Default::default(),
                    has_next_page: false,
                },
            )
            .await,
        )
    })
    .expect("spool page");
    let source = Arc::new(StreamedSource::new("SELECT value FROM example".into(), columns, spool));
    source.append(0, page).expect("append page");
    source.finish(StreamTerminal::Complete);

    cx.update(text_input::bind_keys);
    let (view, cx) = add_rooted_grid(cx, move |window, cx| {
        GridView::with_source(source, Instant::now(), window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(1_280.0), gpui::px(800.0)));
    cx.run_until_parked();
    use gpui_kit::test::TestWindowExt as _;
    cx.update(|window, cx| window.render_frame(cx));
    let (cell_label, row_count, partial) = view.update(cx, |view, cx| {
        let label = view
            .table(cx)
            .update(cx, |table, _| table.delegate_mut().label_of(0, 0).0);
        let source = &view.grid(cx).source;
        (label, source.total(), source.is_partial())
    });
    assert_eq!(cell_label, "<undecodable vendor type>");
    assert_eq!(crate::ui::render::page_summary(row_count, partial, None), "≥ 2 rows");
    assert!(partial, "the incomplete result stays marked partial");
    assert!(
        cx.debug_bounds("page-summary").is_some(),
        "the pager displays the result count"
    );
    let cell = cx.update(|window, _| window.find(crate::ui_tests::table_cell_id(0, 0)).bounds());
    assert!(
        cell.size.width > gpui::px(0.0) && cell.size.height > gpui::px(0.0),
        "the cell is drawn"
    );
}

#[gpui::test]
fn every_column_header_of_a_wide_result_is_drawn(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;

    let columns = 7;
    let source = Arc::new(TypedSource::new(vec![Value::Null; columns]));
    cx.update(text_input::bind_keys);
    let (_view, cx) = cx.add_window_view(|window, cx| GridView::with_source(source, Instant::now(), window, cx));
    cx.simulate_resize(gpui::size(gpui::px(2_600.0), gpui::px(1_000.0)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let report: Vec<String> = (0..columns)
            .map(|index| match window.try_find(("col-header", index)) {
                Some(header) => {
                    let bounds = header.bounds();
                    format!(
                        "{index}: visible={} x={:?} w={:?}",
                        header.visible(),
                        bounds.origin.x,
                        bounds.size.width
                    )
                }
                None => format!("{index}: absent"),
            })
            .collect();
        let drawn = |line: &String| line.contains("visible=true") && !line.contains("w=0px");
        assert!(
            report.iter().all(drawn),
            "column headers not drawn:\n{}",
            report.join("\n")
        );
    });
}
