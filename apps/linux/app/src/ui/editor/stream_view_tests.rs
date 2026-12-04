use super::*;
use crate::ui::editor::outcomes::result_view_key;
use crate::ui::editor::stream_pages::{ResidentPageStore, StreamPageCache, StreamTerminal};
use crate::ui::editor::{StatementIdentity, StatementOutcomeKind};
use bookie_core::{ColumnInfo, QueryResult, Value};
use std::sync::Arc;

fn wait_for_grid(root: &gtk::Widget) -> gtk::ColumnView {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(grid) = named::<gtk::ColumnView>(root, "GtkColumnView") {
            return grid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "selected page did not build its grid"
        );
        gtk::glib::MainContext::default().iteration(false);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn label_references(root: &gtk::Widget) -> Vec<gtk::glib::WeakRef<gtk::Widget>> {
    let mut pending = vec![root.clone()];
    let mut labels = Vec::new();
    while let Some(widget) = pending.pop() {
        if widget.is::<gtk::Label>() {
            labels.push(widget.downgrade());
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            child = next.next_sibling();
            pending.push(next);
        }
    }
    labels
}

fn page(values: &[i64]) -> Arc<QueryResult> {
    Arc::new(QueryResult {
        columns: vec![ColumnInfo {
            name: "id".into(),
            data_type: "int8".into(),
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
        rows: values.iter().map(|value| vec![Value::Int(*value)]).collect(),
        truncated: false,
    })
}

fn streamed(indices: &[u64], pages: Vec<Arc<QueryResult>>, total_rows: usize) -> (StatementOutcome, StreamedResult) {
    let page_row_counts: Vec<usize> = (0..indices.last().map_or(0, |last| *last + 1))
        .map(|index| {
            indices
                .iter()
                .position(|candidate| *candidate == index)
                .and_then(|position| pages.get(position))
                .map_or(1, |page| page.rows.len())
        })
        .collect();
    let columns = pages.first().map_or_else(Vec::new, |page| page.columns.clone());
    let retained_rows = pages.iter().map(|page| page.rows.len()).sum();
    let resident_pages =
        crate::ui::editor::stream_pages::resident_pages_from(indices.iter().copied().zip(pages.iter().cloned()));
    let result = StreamedResult {
        pages: pages.iter().map(Arc::downgrade).collect(),
        page_indices: indices.to_vec(),
        page_row_starts: super::super::stream_pages::page_row_starts_from_counts(&page_row_counts),
        page_row_counts,
        retained_rows,
        columns,
        total_pages: indices.last().map_or(0, |last| last + 1),
        total_rows,
        terminal: StreamTerminal::Loading,
        export: None,
        generation: 0,
        spool: None,
        resident_pages,
    };
    let outcome = StatementOutcome {
        identity: StatementIdentity::default(),
        sql_preview: "SELECT id FROM items".into(),
        sql: "SELECT id FROM items".into(),
        elapsed_ms: 0,
        kind: StatementOutcomeKind::Streamed(Box::new(result.clone())),
        pinned: false,
        detail: Default::default(),
    };
    (outcome, result)
}

type PageLoadRequest = (
    u64,
    u64,
    StatementIdentity,
    bookie_app_services::stream_result_spool::StreamResultSpool,
    Vec<ColumnInfo>,
    ResidentPageStore,
    bookie_results::stream_page_budget::StreamPageLease,
);

fn page_load_request(receiver: &relm4::Receiver<crate::ui::editor::SqlEditorInput>) -> PageLoadRequest {
    let Some(crate::ui::editor::SqlEditorInput::Stream(crate::ui::editor::streaming::Input::LoadPage {
        generation,
        index,
        identity,
        spool,
        columns,
        resident_pages,
        lease,
    })) = receiver.recv_sync()
    else {
        panic!("page visibility did not request the saved page");
    };
    (generation, index, identity, spool, columns, resident_pages, lease)
}

fn complete_page_load_result(
    runtime: &tokio::runtime::Runtime,
    holder: &gtk::Box,
    grid_sender: &relm4::Sender<GridMsg>,
    request: PageLoadRequest,
) {
    let (generation, index, identity, spool, columns, resident_pages, mut lease) = request;
    let result = runtime
        .block_on(spool.load_page_retained(index, columns, lease.clone()))
        .map_err(|error| error.to_string())
        .and_then(|page| {
            if lease.resize_page(&page) {
                Ok(page)
            } else {
                Err("result memory budget is full".into())
            }
        });
    let lease = result.as_ref().ok().map(|_| lease);
    complete_page_load_retained(
        PageLoadContext {
            holder,
            generation,
            index,
            identity,
            grid_sender,
            connection_id: None,
            database: Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
            settings_store: LocalResultSettingsStore::default(),
        },
        result,
        resident_pages,
        lease,
    );
}

fn complete_page_load_with_probe(
    runtime: &tokio::runtime::Runtime,
    holder: &gtk::Box,
    grid_sender: &relm4::Sender<GridMsg>,
    request: PageLoadRequest,
) -> std::sync::Weak<QueryResult> {
    let (generation, index, identity, spool, columns, resident_pages, mut lease) = request;
    let page = runtime
        .block_on(spool.load_page_retained(index, columns, lease.clone()))
        .unwrap();
    assert!(lease.resize_page(&page));
    let weak = Arc::downgrade(&page);
    complete_page_load_retained(
        PageLoadContext {
            holder,
            generation,
            index,
            identity,
            grid_sender,
            connection_id: None,
            database: Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
            settings_store: LocalResultSettingsStore::default(),
        },
        Ok(page),
        resident_pages,
        Some(lease),
    );
    weak
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn a_new_stream_page_is_appended_without_rebuilding_the_pages_already_shown() {
    relm4::adw::init().unwrap();
    let (grid_sender, _) = relm4::channel::<GridMsg>();
    let database = Arc::new(crate::services::database_service::DatabaseService::new_isolated());
    let target = LiveStreamTarget {
        grid_sender: &grid_sender,
        connection_id: None,
        database: database.clone(),
        settings_store: LocalResultSettingsStore::default(),
    };
    let mut cursor = EvictionCursor::default();
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let (first, _) = streamed(&[0], vec![page(&[1, 2])], 2);
    super::super::outcomes::render_outcomes(
        &holder,
        std::slice::from_ref(&first),
        &grid_sender,
        None,
        database,
        LocalResultSettingsStore::default(),
        None,
    );
    let root = holder.clone().upcast::<gtk::Widget>();
    let pages = named::<gtk::Stack>(&root, LIVE_PAGES).expect("live stream pages");
    let labels = label_references(&root);
    assert!(!labels.is_empty());
    let first_grid = pages.first_child().unwrap();
    pages.set_visible_child(&pages.first_child().unwrap());

    let (second, result) = streamed(&[0, 1], vec![page(&[1, 2]), page(&[3])], 3);
    assert!(update_live_stream(&holder, &second, &result, &target, &mut cursor));

    assert_eq!(named::<gtk::Stack>(&root, LIVE_PAGES).as_ref(), Some(&pages));
    assert_eq!(pages.pages().n_items(), 2);
    assert_eq!(pages.first_child().as_ref(), Some(&first_grid));
    assert_eq!(
        pages.visible_child().as_ref(),
        Some(&first_grid),
        "the page the user is reading stays selected"
    );
    let progress = named::<gtk::Label>(&root, LIVE_PROGRESS).unwrap();
    assert_eq!(progress.text(), stream_progress_text(&result));

    pages.set_visible_child(&pages.last_child().unwrap());
    let (third, evicted) = streamed(&[1, 2], vec![page(&[3]), page(&[4])], 4);
    assert!(update_live_stream(&holder, &third, &evicted, &target, &mut cursor));
    assert_eq!(pages.pages().n_items(), 3);
    assert!(pages.child_by_name(&first_grid.widget_name()).is_some());
    assert!(
        first_grid
            .first_child()
            .is_some_and(|child| child.has_css_class("tp-stream-page-placeholder"))
    );
    assert!(named::<gtk::ColumnView>(&first_grid, "GtkColumnView").is_none());
    drop((holder, root, pages, first_grid, progress));
    while gtk::glib::MainContext::default().iteration(false) {}
    assert!(
        labels.iter().all(|label| label.upgrade().is_none()),
        "retired result labels remain alive"
    );
}
#[test]
fn short_retained_pages_use_received_row_positions_after_eviction() {
    let (_, mut result) = streamed(&[5, 6], vec![page(&[105, 106]), page(&[107])], 7);
    result.page_row_counts = vec![1, 1, 1, 1, 0, 2, 1];
    result.page_row_starts = super::super::stream_pages::page_row_starts_from_counts(&result.page_row_counts);
    assert_eq!(stream_page_label(&result, 5), "Rows 5-6");
    assert_eq!(stream_page_label(&result, 6), "Rows 7-7");
    assert_eq!(
        stream_progress_text(&result),
        "Receiving… (total unknown) · Received 7 rows · 7 pages\nEarlier pages can be loaded from temporary storage."
    );
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn a_loaded_page_replaces_only_its_matching_generation_placeholder() {
    relm4::adw::init().unwrap();
    let (sender, _) = relm4::channel::<GridMsg>();
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let page_container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page_container.set_widget_name(&page_widget_name(42, 0));
    let placeholder = relm4::adw::StatusPage::builder().title("Rows 1-2").build();
    placeholder.add_css_class("tp-stream-page-placeholder");
    placeholder.add_css_class("tp-stream-page-loading");
    page_container.append(&placeholder);
    holder.append(&page_container);
    let stale_container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stale_container.set_widget_name(&page_widget_name(43, 0));
    let stale = relm4::adw::StatusPage::builder().title("Rows 1-2").build();
    stale.add_css_class("tp-stream-page-placeholder");
    stale.add_css_class("tp-stream-page-loading");
    stale_container.append(&stale);
    holder.append(&stale_container);
    let window = gtk::Window::builder()
        .default_width(900)
        .default_height(600)
        .child(&holder)
        .build();
    window.present();
    while gtk::glib::MainContext::default().iteration(false) {}

    complete_page_load(
        PageLoadContext {
            holder: &holder,
            generation: 42,
            index: 0,
            identity: StatementIdentity::default(),
            grid_sender: &sender,
            connection_id: None,
            database: Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
            settings_store: LocalResultSettingsStore::default(),
        },
        Ok(page(&[7, 8])),
    );

    let page_root = page_container.clone().upcast::<gtk::Widget>();
    wait_for_grid(&page_root);
    assert!(stale.has_css_class("tp-stream-page-loading"));
    let stale_result = page(&[99]);
    let stale_reference = Arc::downgrade(&stale_result);
    let budget = bookie_results::stream_page_budget::StreamPageBudget::default();
    let lease = budget.retain(&stale_result).unwrap();
    complete_page_load_retained(
        PageLoadContext {
            holder: &holder,
            generation: 44,
            index: 0,
            identity: StatementIdentity::default(),
            grid_sender: &sender,
            connection_id: None,
            database: Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
            settings_store: LocalResultSettingsStore::default(),
        },
        Ok(stale_result),
        ResidentPageStore::default(),
        Some(lease),
    );
    assert!(stale_reference.upgrade().is_none());
    assert_eq!(budget.used_bytes(), 0);
    assert!(stale.has_css_class("tp-stream-page-loading"));
    window.destroy();
}
#[test]
#[ignore = "requires an isolated GTK display"]
fn a_stream_page_retired_before_a_frame_does_not_build_a_grid() {
    relm4::adw::init().unwrap();
    let (sender, _receiver) = relm4::channel::<GridMsg>();
    let result = page(&[1, 2]);
    let retired = Arc::downgrade(&result);
    let widget = build_stream_page_widget(
        &result,
        &sender,
        None,
        Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
        LocalResultSettingsStore::default(),
        result_view_key(StatementIdentity::default(), 0),
        false,
    );
    let holder = widget.clone().downcast::<gtk::Box>().unwrap();
    let window = gtk::Window::builder().default_width(900).default_height(600).build();
    window.present();
    let context = gtk::glib::MainContext::default();
    while context.iteration(false) {}
    window.set_child(Some(&holder));
    assert!(holder.is_mapped());
    window.set_child(gtk::Widget::NONE);
    assert!(holder.first_child().is_none());
    while context.iteration(false) {}
    assert!(holder.first_child().is_none());
    drop(result);
    drop(widget);
    drop(holder);
    assert!(retired.upgrade().is_none());
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(100);
    while std::time::Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(retired.upgrade().is_none());
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn hidden_stream_pages_build_their_grid_only_when_selected() {
    relm4::adw::init().unwrap();
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let (outcome, _) = streamed(&[0, 1], vec![page(&[1, 2]), page(&[3, 4])], 4);
    let (sender, _receiver) = relm4::channel::<GridMsg>();
    super::super::outcomes::render_outcomes(
        &holder,
        &[outcome],
        &sender,
        None,
        Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
        LocalResultSettingsStore::default(),
        None,
    );
    let root = holder.clone().upcast::<gtk::Widget>();
    let pages = named::<gtk::Stack>(&root, LIVE_PAGES).unwrap();
    let first = pages.first_child().unwrap();
    assert!(named::<gtk::ColumnView>(&first, "GtkColumnView").is_none());
    let window = gtk::Window::builder()
        .default_width(900)
        .default_height(600)
        .child(&holder)
        .build();
    window.present();
    let context = gtk::glib::MainContext::default();
    while context.iteration(false) {}
    assert!(named::<gtk::ColumnView>(&first, "GtkColumnView").is_none());
    pages.set_visible_child(&pages.first_child().unwrap());
    while context.iteration(false) {}
    let grid = wait_for_grid(&first);
    pages.set_visible_child(&pages.last_child().unwrap());
    pages.set_visible_child(&pages.first_child().unwrap());
    while context.iteration(false) {}
    assert_eq!(named::<gtk::ColumnView>(&first, "GtkColumnView"), Some(grid));
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn navigating_away_releases_a_cached_page_grid_and_keeps_its_rows_reusable() {
    relm4::adw::init().unwrap();
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let mut cache = StreamPageCache::default();
    let cached_input = page(&[1, 2]);
    cache.append(0, cached_input).unwrap();
    cache.append(1, page(&[3, 4])).unwrap();
    let result = cache.snapshot(StreamTerminal::Loading, None);
    let resident_pages = result.resident_pages.clone();
    let original = result.pages[0].upgrade().unwrap();
    let original_weak = Arc::downgrade(&original);
    let outcome = StatementOutcome {
        identity: StatementIdentity::default(),
        sql_preview: "SELECT id FROM items".into(),
        sql: "SELECT id FROM items".into(),
        elapsed_ms: 0,
        kind: StatementOutcomeKind::Streamed(Box::new(result.clone())),
        pinned: false,
        detail: Default::default(),
    };
    let settings_store = LocalResultSettingsStore::default();
    let database = Arc::new(crate::services::database_service::DatabaseService::new_isolated());
    let (sender, _receiver) = relm4::channel::<GridMsg>();
    super::super::outcomes::render_outcomes(
        &holder,
        &[outcome],
        &sender,
        None,
        database.clone(),
        settings_store.clone(),
        None,
    );
    let root = holder.clone().upcast::<gtk::Widget>();
    let pages = named::<gtk::Stack>(&root, LIVE_PAGES).unwrap();
    let first_page = pages.first_child().unwrap();
    let window = gtk::Window::builder()
        .default_width(900)
        .default_height(600)
        .child(&holder)
        .build();
    window.present();
    let context = gtk::glib::MainContext::default();
    while context.iteration(false) {}
    pages.set_visible_child(&first_page);
    let old_grid_widget = wait_for_grid(&first_page.clone().upcast());
    old_grid_widget.model().unwrap().select_item(1, false);
    let old_grid = old_grid_widget.downgrade();
    drop(old_grid_widget);
    drop(result);
    drop(original);

    pages.set_visible_child(&pages.last_child().unwrap());
    retire_previous_page(&pages, 0, Some(0), Some(1));
    while context.iteration(false) {}

    assert!(
        old_grid.upgrade().is_none(),
        "a hidden cached page must release its GTK grid"
    );
    let (cached, _lease) = resident_pages.get_with_lease(0).expect("decoded page remains in cache");
    assert!(Arc::ptr_eq(&cached, &original_weak.upgrade().unwrap()));
    assert!(
        first_page
            .first_child()
            .is_some_and(|child| child.has_css_class("tp-stream-page-placeholder"))
    );

    first_page
        .first_child()
        .unwrap()
        .add_css_class("tp-stream-page-loading");
    complete_page_load(
        PageLoadContext {
            holder: &holder,
            generation: 0,
            index: 0,
            identity: StatementIdentity::default(),
            grid_sender: &sender,
            connection_id: None,
            database,
            settings_store,
        },
        Ok(cached.clone()),
    );
    pages.set_visible_child(&first_page);
    let new_grid = wait_for_grid(&first_page.clone().upcast());
    assert!(old_grid.upgrade().is_none());
    assert_eq!(cached.rows, vec![vec![Value::Int(1)], vec![Value::Int(2)]]);
    assert!(new_grid.model().unwrap().is_selected(1));
    assert!(new_grid.is_mapped());

    let mut oversized = page(&[0]).as_ref().clone();
    oversized.rows = vec![vec![Value::Bytes(vec![0; 65 * 1024 * 1024])]].into();
    cache.append(2, Arc::new(oversized)).unwrap();
    assert!(resident_pages.get_with_lease(0).is_none());
    assert!(resident_pages.get_with_lease(1).is_none());
    assert!(resident_pages.get_with_lease(2).is_some());
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn hiding_a_streamed_result_releases_its_grid_and_reloads_from_the_spool() {
    relm4::adw::init().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let page = page(&[42]);
    let columns = page.columns.clone();
    let spool = bookie_app_services::stream_result_spool::StreamResultSpoolManager::default()
        .create()
        .unwrap();
    runtime.block_on(spool.append_page(0, page)).unwrap();
    let (mut outcome, mut result) = streamed(&[0], Vec::new(), 1);
    result.generation = 42;
    result.terminal = StreamTerminal::Complete;
    result.columns = columns;
    result.spool = Some(spool);
    outcome.kind = StatementOutcomeKind::Streamed(Box::new(result.clone()));
    let grid_sender = relm4::channel::<GridMsg>().0;
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    super::super::outcomes::render_outcomes(
        &holder,
        &[outcome.clone()],
        &grid_sender,
        None,
        Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
        LocalResultSettingsStore::default(),
        None,
    );
    let root = holder.clone().upcast::<gtk::Widget>();
    let pages = named::<gtk::Stack>(&root, &completed_page_stack_name(42)).unwrap();
    let (sender, receiver) = relm4::channel::<crate::ui::editor::SqlEditorInput>();
    let workspace = gtk::Stack::builder().transition_duration(0).build();
    workspace.add_named(&holder, Some("results"));
    workspace.add_named(&gtk::Box::new(gtk::Orientation::Vertical, 0), Some("other"));
    let window = gtk::Window::builder().child(&workspace).build();
    window.present();
    install_page_loader(&pages, &result, outcome.identity, &sender);
    let weak_page = complete_page_load_with_probe(&runtime, &holder, &grid_sender, page_load_request(&receiver));
    let grid = wait_for_grid(&holder.clone().upcast());
    let page_container = pages.visible_child().unwrap();
    let page_content = page_container.first_child().unwrap();
    let weak_grid = page_content.downgrade();
    drop(page_content);
    drop(grid);

    workspace.set_visible_child_name("other");
    while gtk::glib::MainContext::default().iteration(false) {}

    assert!(
        !weak_grid.upgrade().is_some_and(|grid| grid.is_mapped()),
        "hidden result grid stayed mapped"
    );
    assert!(weak_page.upgrade().is_none());
    assert!(weak_grid.upgrade().is_none());
    workspace.set_visible_child_name("results");
    while gtk::glib::MainContext::default().iteration(false) {}
    let _ = complete_page_load_with_probe(&runtime, &holder, &grid_sender, page_load_request(&receiver));
    let restored = wait_for_grid(&holder.clone().upcast());
    let row = restored
        .model()
        .unwrap()
        .item(0)
        .unwrap()
        .downcast::<crate::ui::row_object::RowObject>()
        .unwrap();
    assert_eq!(row.complete_cells(), Some(vec![Value::Int(42)]));
    window.destroy();
}
#[test]
#[ignore = "requires an isolated GTK display"]
fn a_terminal_status_keeps_retained_grids_unbuilt_until_selected() {
    relm4::adw::init().unwrap();
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let (mut outcome, mut result) = streamed(&[0], vec![page(&[1, 2])], 2);
    result.terminal = StreamTerminal::Failed("fixture failure".into());
    outcome.kind = StatementOutcomeKind::Streamed(Box::new(result));
    let (sender, _receiver) = relm4::channel::<GridMsg>();
    super::super::outcomes::render_outcomes(
        &holder,
        &[outcome],
        &sender,
        None,
        Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
        LocalResultSettingsStore::default(),
        None,
    );
    let root = holder.clone().upcast::<gtk::Widget>();
    let pages = named::<gtk::Stack>(&root, &completed_page_stack_name(0)).unwrap();
    let data = pages.first_child().unwrap();
    let window = gtk::Window::builder()
        .default_width(900)
        .default_height(600)
        .child(&holder)
        .build();
    window.present();
    let context = gtk::glib::MainContext::default();
    while context.iteration(false) {}
    assert_eq!(pages.visible_child(), pages.last_child());
    assert!(named::<gtk::ColumnView>(&data, "GtkColumnView").is_none());
    pages.set_visible_child(&pages.first_child().unwrap());
    while context.iteration(false) {}
    let grid = wait_for_grid(&data);
    assert_eq!(named::<gtk::ColumnView>(&data, "GtkColumnView"), Some(grid));
    window.destroy();
}

fn find_widgets<T: IsA<gtk::Widget>>(root: &gtk::Widget) -> Vec<T> {
    let mut found = Vec::new();
    let mut pending = vec![root.clone()];
    while let Some(widget) = pending.pop() {
        if let Ok(typed) = widget.clone().downcast::<T>() {
            found.push(typed);
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            child = next.next_sibling();
            pending.push(next);
        }
    }
    found
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn the_page_being_read_is_not_evicted_while_the_stream_keeps_loading() {
    relm4::adw::init().unwrap();
    let (grid_sender, _) = relm4::channel::<GridMsg>();
    let database = Arc::new(crate::services::database_service::DatabaseService::new_isolated());
    let target = LiveStreamTarget {
        grid_sender: &grid_sender,
        connection_id: None,
        database: database.clone(),
        settings_store: LocalResultSettingsStore::default(),
    };
    let mut cursor = EvictionCursor::default();
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let original = page(&[1, 2]);
    let retired = Arc::downgrade(&original);
    let columns = original.columns.clone();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let spool = bookie_app_services::stream_result_spool::StreamResultSpoolManager::default()
        .create()
        .unwrap();
    runtime.block_on(spool.append_page(0, original.clone())).unwrap();
    let (first, _) = streamed(&[0], vec![original.clone()], 2);
    super::super::outcomes::render_outcomes(
        &holder,
        std::slice::from_ref(&first),
        &grid_sender,
        None,
        database,
        LocalResultSettingsStore::default(),
        None,
    );
    drop(first);
    drop(original);
    let root = holder.clone().upcast::<gtk::Widget>();
    let pages = named::<gtk::Stack>(&root, LIVE_PAGES).unwrap();
    let first_page = pages.first_child().unwrap();
    pages.set_visible_child(&first_page);
    let (second, result) = streamed(&[0, 1], vec![page(&[1, 2]), page(&[3])], 3);
    assert!(update_live_stream(&holder, &second, &result, &target, &mut cursor));
    let (third, evicted) = streamed(&[1, 2], vec![page(&[3]), page(&[4])], 4);
    assert!(update_live_stream(&holder, &third, &evicted, &target, &mut cursor));
    assert_eq!(pages.visible_child().as_ref(), Some(&first_page));
    assert!(
        first_page
            .first_child()
            .is_some_and(|child| !child.has_css_class("tp-stream-page-placeholder")),
        "the page the user is reading must not be swapped for a placeholder"
    );
    pages.set_visible_child(&pages.last_child().unwrap());
    retire_previous_page(&pages, 0, Some(0), Some(2));
    assert!(
        first_page
            .first_child()
            .is_some_and(|child| child.has_css_class("tp-stream-page-placeholder"))
    );
    while gtk::glib::MainContext::default().iteration(false) {}
    assert!(retired.upgrade().is_none(), "retired page must release its result");
    let reloaded = runtime.block_on(spool.load_page(0, columns)).unwrap();
    assert_eq!(reloaded.rows, vec![vec![Value::Int(1)], vec![Value::Int(2)]]);
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn a_timed_out_stream_keeps_its_last_data_page_and_shows_a_notice() {
    relm4::adw::init().unwrap();
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let (mut outcome, mut result) = streamed(&[0, 1], vec![page(&[1, 2]), page(&[3])], 3);
    result.terminal = StreamTerminal::TimedOut;
    outcome.kind = StatementOutcomeKind::Streamed(Box::new(result));
    let (sender, _receiver) = relm4::channel::<GridMsg>();
    super::super::outcomes::render_outcomes(
        &holder,
        &[outcome],
        &sender,
        None,
        Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
        LocalResultSettingsStore::default(),
        None,
    );
    let root = holder.clone().upcast::<gtk::Widget>();
    let pages = named::<gtk::Stack>(&root, &completed_page_stack_name(0)).unwrap();
    assert_eq!(pages.pages().n_items(), 2, "the timeout is not a third page");
    assert_eq!(pages.visible_child(), pages.last_child());
    let title = pages.page(&pages.visible_child().unwrap()).title();
    assert_eq!(title.as_deref(), Some("Rows 3-3"));
    let banners = find_widgets::<relm4::adw::Banner>(&root);
    assert_eq!(banners.len(), 1);
    assert_eq!(
        banners[0].title(),
        "Query timed out. All received pages remain available."
    );
    let next = find_widgets::<gtk::Button>(&root)
        .into_iter()
        .find(|button| button.label().as_deref() == Some("Next page"))
        .unwrap();
    assert!(!next.is_sensitive());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn live_progress_lookup_does_not_walk_result_pages() {
    relm4::adw::init().unwrap();
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let progress = gtk::Label::new(None);
    progress.set_widget_name(LIVE_PROGRESS);
    let pages = gtk::Stack::new();
    pages.set_widget_name(LIVE_PAGES);
    for _ in 0..200 {
        pages.add_child(&gtk::Label::new(None));
    }
    holder.append(&progress);
    holder.append(&pages);
    NAMED_VISITS.with(|count| count.set(0));
    assert!(named::<gtk::Label>(&holder.upcast::<gtk::Widget>(), LIVE_PROGRESS).is_some());
    assert!(NAMED_VISITS.with(|count| count.get()) < 10);
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn live_eviction_visits_only_pages_evicted_since_the_previous_update() {
    relm4::adw::init().unwrap();
    let (grid_sender, _) = relm4::channel::<GridMsg>();
    let database = Arc::new(crate::services::database_service::DatabaseService::new_isolated());
    let target = LiveStreamTarget {
        grid_sender: &grid_sender,
        connection_id: None,
        database,
        settings_store: LocalResultSettingsStore::default(),
    };
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let progress = gtk::Label::new(None);
    progress.set_widget_name(LIVE_PROGRESS);
    holder.append(&progress);
    let stack = gtk::Stack::new();
    stack.set_widget_name(LIVE_PAGES);
    for index in 0..64 {
        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        container.set_widget_name(&page_widget_name(0, index));
        container.append(&stream_page_placeholder_with_title(format!("Rows {index}")));
        stack.add_titled(&container, Some(&container.widget_name()), "Rows");
    }
    holder.append(&stack);
    stack.set_visible_child(&stack.last_child().unwrap());
    let mut cursor = EvictionCursor::default();
    let mut inspected = 0;
    for first_resident in 1..=32 {
        let indices = (first_resident..64).collect::<Vec<_>>();
        let pages = indices.iter().map(|index| page(&[*index as i64])).collect::<Vec<_>>();
        let (mut outcome, mut result) = streamed(&indices, pages, 64);
        result.total_pages = 64;
        result.page_row_counts = vec![1; 64];
        outcome.kind = StatementOutcomeKind::Streamed(Box::new(result.clone()));
        assert!(update_live_stream(&holder, &outcome, &result, &target, &mut cursor));
        inspected += EVICTION_VISITS.with(std::cell::Cell::get);
    }
    assert!(
        inspected <= 32,
        "each update should inspect only newly evicted pages; inspected {inspected}"
    );
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn a_failed_page_offers_a_retry_without_changing_pages() {
    use std::cell::Cell;
    use std::rc::Rc;
    relm4::adw::init().unwrap();
    let (sender, _) = relm4::channel::<GridMsg>();
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let pages = gtk::Stack::new();
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    container.set_widget_name(&page_widget_name(42, 0));
    let placeholder = relm4::adw::StatusPage::new();
    placeholder.add_css_class("tp-stream-page-placeholder");
    placeholder.add_css_class("tp-stream-page-loading");
    container.append(&placeholder);
    pages.add_named(&container, Some(&page_widget_name(42, 0)));
    holder.append(&pages);
    let window = gtk::Window::builder().child(&holder).build();
    window.present();
    let retry_count = Rc::new(Cell::new(0));
    let observed = retry_count.clone();
    pages.connect_visible_child_notify(move |_| observed.set(observed.get() + 1));
    complete_page_load(
        PageLoadContext {
            holder: &holder,
            generation: 42,
            index: 0,
            identity: StatementIdentity::default(),
            grid_sender: &sender,
            connection_id: None,
            database: Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
            settings_store: LocalResultSettingsStore::default(),
        },
        Err("synthetic failure".into()),
    );
    let retry = placeholder.child().unwrap().downcast::<gtk::Button>().unwrap();
    assert!(retry.is_sensitive());
    retry.emit_clicked();
    assert_eq!(retry_count.get(), 1);
    assert_eq!(pages.visible_child().as_ref(), Some(container.upcast_ref()));
    placeholder.add_css_class("tp-stream-page-loading");
    complete_page_load(
        PageLoadContext {
            holder: &holder,
            generation: 42,
            index: 0,
            identity: StatementIdentity::default(),
            grid_sender: &sender,
            connection_id: None,
            database: Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
            settings_store: LocalResultSettingsStore::default(),
        },
        Err("another failure".into()),
    );
    placeholder
        .child()
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap()
        .emit_clicked();
    assert_eq!(retry_count.get(), 2);
    placeholder.add_css_class("tp-stream-page-loading");
    let result = page(&[42, 99]);
    complete_page_load(
        PageLoadContext {
            holder: &holder,
            generation: 42,
            index: 0,
            identity: StatementIdentity::default(),
            grid_sender: &sender,
            connection_id: None,
            database: Arc::new(crate::services::database_service::DatabaseService::new_isolated()),
            settings_store: LocalResultSettingsStore::default(),
        },
        Ok(result),
    );
    let grid = wait_for_grid(container.upcast_ref());
    let model = grid.model().unwrap();
    assert_eq!(model.n_items(), 2);
    let row = model
        .item(0)
        .unwrap()
        .downcast::<crate::ui::row_object::RowObject>()
        .unwrap();
    assert_eq!(row.complete_cells(), Some(vec![Value::Int(42)]));
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn retrying_a_failed_page_reads_the_retained_spool_and_renders_its_rows() {
    use futures::FutureExt;
    relm4::adw::init().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let spool = bookie_app_services::stream_result_spool::StreamResultSpoolManager::default()
        .create()
        .unwrap();
    let (outcome, mut result) = streamed(&[0], Vec::new(), 1);
    result.generation = 42;
    result.columns = page(&[42]).columns.clone();
    result.spool = Some(spool.clone());
    let (sender, receiver) = relm4::channel::<crate::ui::editor::SqlEditorInput>();
    let grid_sender = relm4::channel::<GridMsg>().0;
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let pages = gtk::Stack::new();
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let page_name = page_widget_name(result.generation, 0);
    container.set_widget_name(&page_name);
    container.append(&crate::ui::editor::outcomes::stream_result_view::stream_page_placeholder(&result, 0));
    pages.add_named(&container, Some(&page_name));
    pages.set_visible_child(&container);
    holder.append(&pages);
    let window = gtk::Window::builder().child(&holder).build();
    window.present();
    let reservation = result
        .resident_pages
        .reserve(bookie_results::stream_page_budget::MAX_RETAINED_STREAM_PAGE_BYTES)
        .unwrap();
    install_page_loader(&pages, &result, outcome.identity, &sender);

    let blocked = container
        .first_child()
        .unwrap()
        .downcast::<relm4::adw::StatusPage>()
        .unwrap();
    let retry = blocked.child().unwrap().downcast::<gtk::Button>().unwrap();
    drop(reservation);
    retry.emit_clicked();
    complete_page_load_result(&runtime, &holder, &grid_sender, page_load_request(&receiver));
    let placeholder = container
        .first_child()
        .unwrap()
        .downcast::<relm4::adw::StatusPage>()
        .unwrap();
    let retry = placeholder.child().unwrap().downcast::<gtk::Button>().unwrap();
    assert!(retry.is_focusable());
    runtime.block_on(spool.append_page(0, page(&[42]))).unwrap();
    retry.emit_clicked();
    assert!(placeholder.has_css_class("tp-stream-page-loading"));
    assert!(placeholder.child().is_none());
    retry.emit_clicked();
    assert!(pages.visible_child().is_some_and(|visible| visible == container));

    complete_page_load_result(&runtime, &holder, &grid_sender, page_load_request(&receiver));
    assert!(
        receiver.recv().now_or_never().flatten().is_none(),
        "one retry must issue only one load"
    );
    let grid = wait_for_grid(&container.clone().upcast());
    let row = grid
        .model()
        .unwrap()
        .item(0)
        .unwrap()
        .downcast::<crate::ui::row_object::RowObject>()
        .unwrap();
    assert_eq!(row.complete_cells(), Some(vec![Value::Int(42)]));
    window.destroy();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn a_page_without_a_retained_copy_keeps_its_unavailable_state() {
    relm4::adw::init().unwrap();
    let (outcome, mut result) = streamed(&[0], Vec::new(), 1);
    result.generation = 42;
    let (sender, _) = relm4::channel::<crate::ui::editor::SqlEditorInput>();
    let pages = gtk::Stack::new();
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let page_name = page_widget_name(result.generation, 0);
    container.set_widget_name(&page_name);
    container.append(&crate::ui::editor::outcomes::stream_result_view::stream_page_placeholder(&result, 0));
    pages.add_named(&container, Some(&page_name));
    pages.set_visible_child(&container);
    let window = gtk::Window::builder().child(&pages).build();
    window.present();
    install_page_loader(&pages, &result, outcome.identity, &sender);

    let status = container
        .first_child()
        .unwrap()
        .downcast::<relm4::adw::StatusPage>()
        .unwrap();
    assert!(!status.title().is_empty());
    assert!(status.child().is_none());
    assert!(!status.has_css_class("tp-stream-page-loading"));
    window.destroy();
}
