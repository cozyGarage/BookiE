use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use bookie_core::{
    ColumnInfo, ConnectOptions, Connection, DriverError, Environment, ExecResult, OperationControl, QueryResult,
    QueryResultBatch, TableInfo, Value,
};
use relm4::adw::prelude::*;
use relm4::{Component, ComponentController, Controller};
use relm4::{adw, gtk};
use sourceview5::prelude::*;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{RunMessage, SqlEditor, SqlEditorInit, SqlEditorInput, bookmarks};
use crate::services::database_service::{ConnectionMetadata, DatabaseService, ReconnectParams};

struct PendingQuery {
    dedicated_session: bool,
    sql: String,
    token: CancellationToken,
    parameters: Vec<Value>,
    release: oneshot::Sender<Result<QueryResultBatch, DriverError>>,
}

struct HeldConnection {
    calls: Arc<AtomicUsize>,
    requests: mpsc::Sender<PendingQuery>,
    sessions: Arc<SessionCounts>,
}

#[async_trait::async_trait]
impl Connection for HeldConnection {
    async fn query_result_sets_controlled(
        &self,
        sql: &str,
        parameters: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        let (release, wait) = oneshot::channel();
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests
            .send(PendingQuery {
                dedicated_session: false,
                sql: sql.into(),
                token: control.cancellation_token().clone(),
                parameters: parameters.to_vec(),
                release,
            })
            .unwrap();
        wait.await.unwrap()
    }

    fn supports_server_cancellation(&self) -> bool {
        true
    }

    async fn open_session(&self) -> Result<Box<dyn bookie_core::Session>, DriverError> {
        let wait = self.sessions.open_wait.lock().unwrap().take();
        if let Some(wait) = wait {
            wait.await.unwrap();
        }
        Ok(Box::new(HeldSession {
            calls: self.calls.clone(),
            requests: self.requests.clone(),
            counts: self.sessions.clone(),
            transaction_open: false,
        }))
    }

    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        Ok(Vec::new())
    }

    async fn fetch_columns(&self, _schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        Ok(if table == "edit_fixture" {
            vec![edit_column("id", true), edit_column("name", false)]
        } else {
            Vec::new()
        })
    }

    async fn fetch_rows(
        &self,
        _schema: Option<&str>,
        _table: &str,
        _offset: u64,
        _limit: u64,
    ) -> Result<QueryResult, DriverError> {
        Err(DriverError::Unsupported("browse".into()))
    }

    async fn query(&self, _sql: &str) -> Result<QueryResult, DriverError> {
        Err(DriverError::Unsupported("uncontrolled query".into()))
    }

    async fn execute(&self, _sql: &str) -> Result<ExecResult, DriverError> {
        Err(DriverError::Unsupported("execute".into()))
    }

    async fn execute_params(&self, _sql: &str, _params: &[Value]) -> Result<ExecResult, DriverError> {
        Err(DriverError::Unsupported("execute".into()))
    }

    async fn execute_in_transaction(&self, _statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        Err(DriverError::Unsupported("transaction".into()))
    }

    async fn ping(&self) -> Result<(), DriverError> {
        Ok(())
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

struct EditorFixture {
    controller: Controller<SqlEditor>,
    database: Arc<DatabaseService>,
    connection_id: Uuid,
    calls: Arc<AtomicUsize>,
    sessions: Arc<SessionCounts>,
    requests: mpsc::Receiver<PendingQuery>,
    outputs: mpsc::Receiver<super::SqlEditorOutput>,
    _runtime: tokio::runtime::Runtime,
}

impl EditorFixture {
    fn new() -> Self {
        adw::init().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let database = Arc::new(DatabaseService::new_isolated());
        let connection_id = Uuid::new_v4();
        let (requests, incoming) = mpsc::channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let sessions = Arc::new(SessionCounts::default());
        assert!(database.activate(
            connection_id,
            ConnectionMetadata {
                id: connection_id,
                name: "editor dispatch fixture".into(),
                driver_id: "sqlite".into(),
                environment: Environment::Local,
                read_only: false,
                server_version: None,
                query_timeout_secs: None,
            },
            Box::new(HeldConnection {
                calls: calls.clone(),
                requests,
                sessions: sessions.clone(),
            }),
            None,
            false,
            ReconnectParams {
                driver: Arc::new(drivers_sqlite::SqliteDriver),
                opts: ConnectOptions::default(),
                ssh: None,
                environment: bookie_transport::SshEnvironment::builtin(bookie_ssh::UnknownHostKey::Refuse),
            },
        ));
        let (output_sender, outputs) = mpsc::channel();
        let controller = SqlEditor::builder()
            .launch(SqlEditorInit {
                schema_index: Default::default(),
                initial_query: Some("SELECT 1;".into()),
                connection_id: Some(connection_id),
                history: None,
                database: database.clone(),
                preferences: crate::services::preferences::PreferencesStore::new(),
                change_trackers: Default::default(),
                tab_id: uuid::Uuid::new_v4(),
            })
            .connect_receiver(move |_, output| {
                let _ = output_sender.send(output);
            });
        drop(_entered);
        Self {
            controller,
            database,
            connection_id,
            calls,
            sessions,
            requests: incoming,
            outputs,
            _runtime: runtime,
        }
    }

    fn open_transaction(&self) -> Uuid {
        spin_until(|| self.controller.model().session_button.is_sensitive());
        self.controller.model().session_button.set_active(true);
        spin_until(|| self.controller.model().session.is_some());
        let session_id = self.controller.model().session.as_ref().unwrap().id;
        self.controller.model().source_view.buffer().set_text("BEGIN;");
        self.controller
            .sender()
            .send(SqlEditorInput::Run(RunMessage::Run))
            .unwrap();
        spin_until(|| {
            self.controller.model().session_transaction_open() && self.controller.model().run_button.is_sensitive()
        });
        self.controller.model().source_view.buffer().set_text("SELECT 1;");
        self.process_inputs();
        session_id
    }

    fn next_query(&self) -> PendingQuery {
        let mut pending = None;
        spin_until(|| {
            pending = self.requests.try_recv().ok();
            pending.is_some()
        });
        pending.unwrap()
    }

    fn shortcut(&self, trigger: &str, secondary: bool) {
        let model = self.controller.model();
        let view = if secondary {
            model.split_view.secondary_view()
        } else {
            &model.source_view
        };
        let wanted = crate::ui::shortcut::parse(trigger).to_str();
        let controllers = view.observe_controllers();
        for index in 0..controllers.n_items() {
            let Some(controller) = controllers.item(index).and_downcast::<gtk::ShortcutController>() else {
                continue;
            };
            for item in 0..controller.n_items() {
                let shortcut = controller.item(item).and_downcast::<gtk::Shortcut>().unwrap();
                if shortcut.trigger().unwrap().to_str() == wanted {
                    assert!(
                        shortcut
                            .action()
                            .unwrap()
                            .activate(gtk::ShortcutActionFlags::empty(), view, None)
                    );
                    return;
                }
            }
        }
        panic!("installed editor shortcut was not found");
    }

    fn process_inputs(&self) {
        let visible = !self.controller.model().split_view.secondary_view().is_visible();
        self.controller
            .sender()
            .send(SqlEditorInput::SplitToggled(visible))
            .unwrap();
        spin_until(|| self.controller.model().split_view.secondary_view().is_visible() == visible);
    }

    fn finish(&self, query: PendingQuery, result: Result<QueryResultBatch, DriverError>) {
        query.release.send(result).unwrap();
        spin_until(|| self.controller.model().run_button.is_sensitive());
    }
}

impl Drop for EditorFixture {
    fn drop(&mut self) {
        self.database.close(self.connection_id);
    }
}

#[track_caller]
fn spin_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let context = gtk::glib::MainContext::default();
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "editor did not complete the expected transition"
        );
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn success() -> Result<QueryResultBatch, DriverError> {
    Ok(QueryResultBatch::single(QueryResult {
        columns: Vec::new(),
        rows: Vec::new().into(),
        truncated: false,
    }))
}

fn edit_column(name: &str, primary_key: bool) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: if primary_key { "integer" } else { "text" }.into(),
        nullable: !primary_key,
        primary_key,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    }
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn stale_set_null_does_not_modify_a_replacement_query_result_draft() {
    use crate::ui::grid::GridMsg;
    use crate::ui::row_object::RowObject;

    let fixture = EditorFixture::new();
    fixture
        .controller
        .model()
        .source_view
        .buffer()
        .set_text("SELECT id, name FROM edit_fixture");
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Run(RunMessage::Run))
        .unwrap();
    let query = fixture.next_query();
    fixture.finish(
        query,
        Ok(QueryResultBatch::single(QueryResult {
            columns: vec![edit_column("id", true), edit_column("name", false)],
            rows: vec![vec![Value::Int(1), Value::Text("original".into())]].into(),
            truncated: false,
        })),
    );
    let mut model = None;
    spin_until(|| {
        model = fixture.controller.model().editable_result_store_for_test();
        model.is_some()
    });
    let model = model.unwrap();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Grid(GridMsg::DuplicateRow {
            row_position: 0,
            row_key: vec![Value::Int(1)],
            draft_id: None,
        }))
        .unwrap();
    spin_until(|| model.n_items() == 2);
    let first = model.item(0).unwrap().downcast::<RowObject>().unwrap();
    let first_id = first.draft_id().unwrap();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Grid(GridMsg::DuplicateRow {
            row_position: 1,
            row_key: vec![Value::Int(1)],
            draft_id: None,
        }))
        .unwrap();
    spin_until(|| model.n_items() == 3);
    let replacement = model.item(0).unwrap().downcast::<RowObject>().unwrap();
    assert_ne!(replacement.draft_id(), Some(first_id));
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Grid(GridMsg::CellEditedValue {
            row_position: 0,
            col_index: 1,
            value: Value::Text("stale".into()),
            row_key: Vec::new(),
            draft_id: Some(first_id),
        }))
        .unwrap();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Grid(GridMsg::DuplicateRow {
            row_position: 0,
            row_key: Vec::new(),
            draft_id: Some(first_id),
        }))
        .unwrap();
    fixture.process_inputs();
    assert_eq!(model.n_items(), 3);
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Grid(GridMsg::SetCellNull {
            row_position: 0,
            col_index: 1,
            row_key: Vec::new(),
            draft_id: Some(first_id),
        }))
        .unwrap();
    fixture.process_inputs();
    assert_eq!(replacement.cell_value(1), Value::Text("original".into()));
    let current = model.item(0).unwrap().downcast::<RowObject>().unwrap();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Grid(GridMsg::CellEditedValue {
            row_position: 0,
            col_index: 1,
            value: Value::Text("accepted".into()),
            row_key: Vec::new(),
            draft_id: current.draft_id(),
        }))
        .unwrap();
    fixture.process_inputs();
    assert_eq!(
        model.item(0).unwrap().downcast::<RowObject>().unwrap().cell_value(1),
        Value::Text("accepted".into())
    );
}

fn parameter_response() -> SqlEditorInput {
    SqlEditorInput::Run(RunMessage::RunWithParameters {
        sql: "SELECT :value;".into(),
        anchor: None,
        planned: super::PlannedStatements {
            statements: vec!["SELECT :value;".into()],
            source_ranges: std::iter::once(0.."SELECT :value;".len()).collect(),
            error_policy: bookie_core::sql_syntax::script::BatchErrorPolicy::StopScript,
            settings_check: None,
        },
        values: [("value".into(), Value::Int(2))].into(),
    })
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn bookmark_shortcut_from_the_secondary_pane_scrolls_that_pane_to_the_target() {
    assert_bookmark_shortcut_scrolls_originating_pane(true);
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn bookmark_shortcut_from_the_primary_pane_scrolls_that_pane_to_the_target() {
    assert_bookmark_shortcut_scrolls_originating_pane(false);
}

fn assert_bookmark_shortcut_scrolls_originating_pane(secondary_pane: bool) {
    let fixture = EditorFixture::new();
    let (buffer, target_view) = {
        let model = fixture.controller.model();
        let buffer = model.source_view.buffer().downcast::<sourceview5::Buffer>().unwrap();
        model.split_view.set_visible(true);
        let target_view = if secondary_pane {
            model.split_view.secondary_view().clone()
        } else {
            model.source_view.clone()
        };
        (buffer, target_view)
    };
    let query = (0..200)
        .map(|line| format!("SELECT {line};"))
        .collect::<Vec<_>>()
        .join("\n");
    buffer.set_text(&query);
    buffer.create_source_mark(None, bookmarks::CATEGORY, &buffer.iter_at_line(180).unwrap());
    buffer.place_cursor(&buffer.start_iter());

    let window = gtk::Window::builder()
        .default_width(900)
        .default_height(400)
        .child(fixture.controller.widget())
        .build();
    window.present();
    spin_until(|| target_view.is_mapped() && target_view.height() > 0);
    assert!(target_view.grab_focus());
    spin_until(|| target_view.has_focus());
    let target_scroll = target_view.vadjustment().unwrap();
    target_scroll.set_value(0.0);
    let initial_scroll = target_scroll.value();

    fixture.shortcut("<Primary><Shift>Down", secondary_pane);

    spin_until(|| buffer.iter_at_mark(&buffer.get_insert()).line() == 180);
    spin_until(|| target_scroll.value() > initial_scroll);

    buffer.place_cursor(&buffer.iter_at_line(199).unwrap());
    target_scroll.set_value(initial_scroll);
    fixture.shortcut("<Primary><Shift>Up", secondary_pane);

    spin_until(|| buffer.iter_at_mark(&buffer.get_insert()).line() == 180);
    spin_until(|| target_scroll.value() > initial_scroll);
    window.close();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn ctrl_alt_minus_returns_the_caret_to_the_last_edit() {
    let fixture = EditorFixture::new();
    let buffer = fixture.controller.model().source_view.buffer();
    let view = fixture.controller.model().source_view.clone();
    buffer.set_text(
        &(0..20)
            .map(|line| format!("SELECT {line};"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    buffer.place_cursor(&buffer.iter_at_line(5).unwrap());
    buffer.insert_at_cursor("/* edited */ ");
    let edited = buffer.iter_at_mark(&buffer.get_insert()).offset();
    buffer.place_cursor(&buffer.start_iter());

    let window = gtk::Window::builder()
        .default_width(900)
        .default_height(400)
        .child(fixture.controller.widget())
        .build();
    window.present();
    spin_until(|| view.is_mapped() && view.height() > 0);
    assert!(view.grab_focus());
    spin_until(|| view.has_focus());

    fixture.shortcut("<Primary><Alt>minus", false);
    spin_until(|| buffer.iter_at_mark(&buffer.get_insert()).offset() == edited);
    window.close();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn editor_waits_for_its_session_before_accepting_any_run_input() {
    let fixture = EditorFixture::new();
    let (release, wait) = oneshot::channel();
    fixture.sessions.open_wait.lock().unwrap().replace(wait);
    fixture.controller.model().session_button.set_active(true);
    spin_until(|| fixture.controller.model().session_open_in_flight);
    assert!(!fixture.controller.model().run_button.is_sensitive());
    for secondary in [false, true] {
        fixture.shortcut("<Primary>Return", secondary);
        fixture.shortcut("<Primary><Shift>Return", secondary);
    }
    fixture.controller.sender().send(parameter_response()).unwrap();
    fixture.process_inputs();
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0);
    assert!(fixture.requests.try_recv().is_err());
    release.send(()).unwrap();
    spin_until(|| fixture.controller.model().session.is_some() && fixture.controller.model().run_button.is_sensitive());
    fixture.shortcut("<Primary>Return", false);
    let running = fixture.next_query();
    assert!(running.dedicated_session);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
    fixture.finish(running, success());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn editor_inputs_cannot_dispatch_or_cancel_an_active_query() {
    let fixture = EditorFixture::new();
    fixture.controller.model().run_button.emit_clicked();
    let running = fixture.next_query();
    for secondary in [false, true] {
        fixture.shortcut("<Primary>Return", secondary);
        fixture.shortcut("<Primary><Shift>Return", secondary);
    }
    fixture.controller.sender().send(parameter_response()).unwrap();
    fixture.process_inputs();
    assert!(!running.token.is_cancelled());
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
    assert!(fixture.requests.try_recv().is_err());
    fixture.finish(running, success());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn editor_dispatch_resumes_after_success_cancel_and_timeout() {
    let fixture = EditorFixture::new();
    for (count, result) in [success(), Err(DriverError::Cancelled), Err(DriverError::TimedOut)]
        .into_iter()
        .enumerate()
    {
        fixture.shortcut("<Primary>Return", false);
        let running = fixture.next_query();
        assert_eq!(fixture.calls.load(Ordering::SeqCst), count + 1);
        if matches!(&result, Err(DriverError::Cancelled)) {
            fixture
                .controller
                .sender()
                .send(SqlEditorInput::Run(RunMessage::Cancel))
                .unwrap();
            fixture.process_inputs();
            assert!(running.token.is_cancelled());
            fixture.shortcut("<Primary><Shift>Return", false);
            fixture.process_inputs();
            assert_eq!(fixture.calls.load(Ordering::SeqCst), count + 1);
            assert!(!fixture.controller.model().run_button.is_sensitive());
        }
        fixture.finish(running, result);
    }
    fixture.controller.sender().send(parameter_response()).unwrap();
    let parameterized = fixture.next_query();
    assert_eq!(parameterized.parameters, [Value::Int(2)]);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 4);
    fixture.finish(parameterized, success());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn commenting_selected_lines_publishes_one_complete_query_change() {
    let fixture = EditorFixture::new();
    let buffer = fixture.controller.model().source_view.buffer();
    let original = "SELECT '東京';\n".repeat(100);
    buffer.set_text(&original);
    let context = gtk::glib::MainContext::default();
    while context.iteration(false) {}
    while fixture.outputs.try_recv().is_ok() {}
    buffer.select_range(&buffer.start_iter(), &buffer.end_iter());
    fixture.controller.emit(SqlEditorInput::ToggleLineComment);
    let expected = "-- SELECT '東京';\n".repeat(100);
    spin_until(|| buffer.text(&buffer.start_iter(), &buffer.end_iter(), true) == expected);
    let deadline = Instant::now() + Duration::from_millis(100);
    while Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(1));
    }
    let changes: Vec<_> = fixture
        .outputs
        .try_iter()
        .filter_map(|output| match output {
            super::SqlEditorOutput::QueryChanged(text) => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        changes,
        vec![expected],
        "one user action must publish only its completed query"
    );
    let buffer = buffer.downcast::<sourceview5::Buffer>().unwrap();
    buffer.undo();
    assert_eq!(buffer.text(&buffer.start_iter(), &buffer.end_iter(), true), original);
}

fn published_queries(fixture: &EditorFixture) -> Vec<String> {
    let context = gtk::glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_millis(50);
    while Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(1));
    }
    fixture
        .outputs
        .try_iter()
        .filter_map(|output| match output {
            super::SqlEditorOutput::QueryChanged(text) => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn query_publication_waits_for_nested_actions_and_keeps_ordinary_edits_immediate() {
    let fixture = EditorFixture::new();
    let buffer = fixture.controller.model().source_view.buffer();
    published_queries(&fixture);
    buffer.begin_user_action();
    buffer.begin_user_action();
    buffer.insert(&mut buffer.end_iter(), " SELECT 2;");
    buffer.end_user_action();
    assert!(published_queries(&fixture).is_empty());
    buffer.end_user_action();
    assert_eq!(published_queries(&fixture), ["SELECT 1; SELECT 2;"]);
    buffer.begin_user_action();
    buffer.end_user_action();
    assert!(published_queries(&fixture).is_empty());
    buffer.insert(&mut buffer.end_iter(), " SELECT 3;");
    assert_eq!(published_queries(&fixture), ["SELECT 1; SELECT 2; SELECT 3;"]);
}

fn exposed_toolbar(fixture: &EditorFixture) -> ([gtk::Button; 3], [gtk::Widget; 2]) {
    let model = fixture.controller.model();
    model.cancel_button.set_visible(true);
    model.running_spinner.set_visible(true);
    model.longer_timeout_button.set_label("Run again with a longer timeout");
    model.longer_timeout_button.set_visible(true);
    model.status.set_label("Received 1000000 rows");
    let secondary = model.pin_button.parent().unwrap();
    secondary
        .observe_children()
        .iter::<gtk::glib::Object>()
        .flatten()
        .filter_map(|child| child.downcast::<gtk::MenuButton>().ok())
        .next()
        .unwrap()
        .set_visible(true);
    (
        [
            model.run_button.clone(),
            model.cancel_button.clone(),
            model.longer_timeout_button.clone(),
        ],
        [model.run_button.parent().unwrap().parent().unwrap(), secondary],
    )
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn editor_actions_fit_narrow_rows_with_running_and_retry_controls() {
    for width in [630, 600, 910] {
        for style in ["", ".resource-toolbar { font-size: 20px; }"] {
            assert_editor_toolbar_fits(width, style);
        }
    }
}

fn assert_editor_toolbar_fits(width: i32, style: &str) {
    let fixture = EditorFixture::new();
    let root = fixture.controller.widget();
    let transaction_id = fixture.open_transaction();
    let (buttons, bars) = exposed_toolbar(&fixture);
    fixture
        .controller
        .model()
        .transaction_actions
        .row
        .add_css_class("resource-toolbar");
    assert!(root.measure(gtk::Orientation::Horizontal, -1).0 <= 600);
    let toolbar = root.first_child().unwrap().downcast::<adw::ToolbarView>().unwrap();
    let layout = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sidebar.set_size_request(370, -1);
    layout.append(&sidebar);
    layout.append(root);
    layout.set_size_request(width + 370, -1);
    let window = gtk::Window::builder()
        .default_width(width + 370)
        .default_height(700)
        .child(&layout)
        .build();
    window.present();
    let css = gtk::CssProvider::new();
    for widget in [bars[0].clone(), bars[1].clone(), buttons[2].clone().upcast()] {
        widget.add_css_class("resource-toolbar");
    }
    gtk::style_context_add_provider_for_display(&root.display(), &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    css.load_from_string(style);
    let ready = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = ready.clone();
    let frames = std::cell::Cell::new(0);
    window.add_tick_callback(move |_, _| {
        frames.set(frames.get() + 1);
        if frames.get() < 2 {
            return gtk::glib::ControlFlow::Continue;
        }
        observed.set(true);
        gtk::glib::ControlFlow::Break
    });
    window.present();
    spin_until(|| ready.get() && root.width() > 0 && buttons.iter().all(|button| button.width() > 0));
    assert_eq!(root.width(), width, "window allocation: {}", window.width());
    assert_eq!(sidebar.width(), 370);
    assert!(root.width() <= width);
    let toolbar_minimum = toolbar.measure(gtk::Orientation::Horizontal, -1).0;
    assert!(
        toolbar_minimum <= root.width(),
        "toolbar minimum width exceeds editor allocation: requested={toolbar_minimum} available={}",
        root.width()
    );
    for bar in &bars {
        assert!(bar.measure(gtk::Orientation::Horizontal, -1).0 <= root.width());
    }
    for button in &buttons {
        let bounds = button.compute_bounds(root).unwrap();
        assert!(bounds.x() >= 0.0 && bounds.y() >= 0.0);
        assert!(
            bounds.x() + bounds.width() <= root.width() as f32 + 0.5,
            "button={} requested={width} actual={} style={style} bounds={bounds:?}",
            button.label().unwrap_or_default(),
            root.width()
        );
        assert!(bounds.y() + bounds.height() <= root.height() as f32 + 0.5);
        assert!(button.is_visible());
    }
    let model = fixture.controller.model();
    assert_eq!(model.toolbar_transaction_id(), Some(transaction_id));
    let mut extra: Vec<gtk::Widget> = vec![model.run_options.clone().upcast()];
    for child in model
        .transaction_actions
        .row
        .observe_children()
        .iter::<gtk::glib::Object>()
        .flatten()
    {
        if let Ok(child) = child.downcast::<gtk::FlowBoxChild>() {
            extra.push(child.child().unwrap());
        }
    }
    for widget in extra {
        let bounds = widget.compute_bounds(root).unwrap();
        assert!(
            bounds.x() >= 0.0 && bounds.x() + bounds.width() <= root.width() as f32 + 0.5,
            "new action does not fit: {bounds:?}"
        );
        assert!(bounds.y() + bounds.height() <= root.height() as f32 + 0.5);
    }
    assert!(model.source_view.height() > 0);
    gtk::style_context_remove_provider_for_display(&root.display(), &css);
    window.close();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn completing_a_query_does_not_shift_the_editor_when_status_text_changes() {
    let fixture = EditorFixture::new();
    let (source_view, run_button, run_options, status) = {
        let model = fixture.controller.model();
        (
            model.source_view.clone(),
            model.run_button.clone(),
            model.run_options.clone(),
            model.status.clone(),
        )
    };
    let root = fixture.controller.widget();
    let window = gtk::Window::builder()
        .default_width(917)
        .default_height(700)
        .child(root)
        .build();
    window.present();
    let frames = std::rc::Rc::new(std::cell::Cell::new(0));
    let observed = frames.clone();
    window.add_tick_callback(move |_, _| {
        let count = observed.get() + 1;
        observed.set(count);
        if count < 2 {
            gtk::glib::ControlFlow::Continue
        } else {
            gtk::glib::ControlFlow::Break
        }
    });
    spin_until(|| frames.get() >= 2 && root.width() > 0 && run_button.width() > 0);
    assert_eq!(root.width(), 917);
    assert!(source_view.height() > 0);
    let editor_y_before = source_view.compute_bounds(root).unwrap().y();
    let run_y_before = run_button.compute_bounds(root).unwrap().y();
    let run_options_y_before = run_options.compute_bounds(root).unwrap().y();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Run(RunMessage::Run))
        .unwrap();
    let query = fixture.next_query();
    fixture.finish(query, success());
    spin_until(|| status.label().starts_with("done in"));
    frames.set(0);
    let observed = frames.clone();
    window.add_tick_callback(move |_, _| {
        let count = observed.get() + 1;
        observed.set(count);
        if count < 2 {
            gtk::glib::ControlFlow::Continue
        } else {
            gtk::glib::ControlFlow::Break
        }
    });
    spin_until(|| frames.get() >= 2);
    let editor_y_after = source_view.compute_bounds(root).unwrap().y();
    let run_y_after = run_button.compute_bounds(root).unwrap().y();
    let run_options_y_after = run_options.compute_bounds(root).unwrap().y();
    assert_eq!(editor_y_after, editor_y_before);
    assert_eq!(run_y_after, run_y_before);
    assert_eq!(run_options_y_after, run_options_y_before);
    window.close();
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn run_scope_menu_executes_the_current_statement_and_blocks_overlap() {
    let fixture = EditorFixture::new();
    fixture
        .controller
        .model()
        .source_view
        .buffer()
        .set_text("SELECT 1; SELECT 2;");
    let buffer = fixture.controller.model().source_view.buffer();
    buffer.place_cursor(&buffer.end_iter());
    fixture
        .controller
        .widget()
        .activate_action("editor-run.current", None)
        .unwrap();
    let running = fixture.next_query();
    assert_eq!(running.sql.trim(), "SELECT 2");
    fixture
        .controller
        .widget()
        .activate_action("editor-run.all", None)
        .unwrap();
    fixture.process_inputs();
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
    fixture.finish(running, success());
}

#[derive(Default)]
struct SessionCounts {
    open_wait: std::sync::Mutex<Option<oneshot::Receiver<()>>>,
    commits: AtomicUsize,
    rollbacks: AtomicUsize,
    closes: AtomicUsize,
}

struct HeldSession {
    calls: Arc<AtomicUsize>,
    requests: mpsc::Sender<PendingQuery>,
    counts: Arc<SessionCounts>,
    transaction_open: bool,
}

#[async_trait::async_trait]
impl bookie_core::Session for HeldSession {
    async fn query_params_controlled(
        &mut self,
        sql: &str,
        parameters: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        if sql.trim().trim_end_matches(';').eq_ignore_ascii_case("BEGIN") {
            self.transaction_open = true;
            return Ok(QueryResult {
                columns: Vec::new(),
                rows: Vec::new().into(),
                truncated: false,
            });
        }
        if sql == "COMMIT" {
            self.transaction_open = false;
            self.counts.commits.fetch_add(1, Ordering::SeqCst);
            return Ok(QueryResult {
                columns: Vec::new(),
                rows: Vec::new().into(),
                truncated: false,
            });
        }
        if sql == "ROLLBACK" {
            self.transaction_open = false;
            self.counts.rollbacks.fetch_add(1, Ordering::SeqCst);
            return Ok(QueryResult {
                columns: Vec::new(),
                rows: Vec::new().into(),
                truncated: false,
            });
        }
        let (release, wait) = oneshot::channel();
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests
            .send(PendingQuery {
                dedicated_session: true,
                sql: sql.into(),
                token: control.cancellation_token().clone(),
                parameters: parameters.to_vec(),
                release,
            })
            .unwrap();
        Ok(wait.await.unwrap()?.result_sets.remove(0))
    }

    fn is_usable(&self) -> bool {
        true
    }
    fn transaction_open(&self) -> bool {
        self.transaction_open
    }
    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        self.counts.closes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn transaction_buttons_close_only_the_idle_owned_session() {
    let fixture = EditorFixture::new();
    let id = fixture.open_transaction();
    assert!(fixture.controller.model().transaction_actions.row.is_visible());
    fixture.shortcut("<Primary>Return", false);
    let query = fixture.next_query();
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Run(RunMessage::SessionAction {
            session_id: id,
            commit: true,
        }))
        .unwrap();
    fixture.process_inputs();
    assert_eq!(fixture.sessions.commits.load(Ordering::SeqCst), 0);
    assert!(!fixture.controller.model().transaction_actions.row.is_sensitive());
    fixture.finish(query, success());
    fixture.process_inputs();
    assert!(fixture.controller.model().session_action_idle());
    assert!(
        fixture.controller.model().session.is_some(),
        "session removed: {}",
        fixture.controller.model().status.label()
    );
    assert!(
        fixture.controller.model().session_transaction_open(),
        "transaction cleared: {}",
        fixture.controller.model().status.label()
    );
    assert_eq!(fixture.controller.model().toolbar_transaction_id(), Some(id));
    let row = fixture.controller.model().transaction_actions.row.clone();
    assert!(row.is_sensitive());
    let commit = row
        .child_at_index(1)
        .unwrap()
        .child()
        .and_downcast::<gtk::Button>()
        .unwrap();
    assert_eq!(commit.label().as_deref(), Some("Commit & close session"));
    commit.emit_clicked();
    spin_until(|| fixture.controller.model().session.is_none());
    spin_until(|| fixture.sessions.closes.load(Ordering::SeqCst) == 1);
    assert_eq!(fixture.sessions.commits.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture.controller.model().status.label().as_str(),
        bookie_app_services::tr!("Session committed")
    );
    let replacement = fixture.open_transaction();
    assert_ne!(replacement, id);
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Run(RunMessage::SessionAction {
            session_id: id,
            commit: false,
        }))
        .unwrap();
    fixture.process_inputs();
    assert_eq!(fixture.sessions.rollbacks.load(Ordering::SeqCst), 0);
    let rollback = row
        .child_at_index(2)
        .unwrap()
        .child()
        .and_downcast::<gtk::Button>()
        .unwrap();
    rollback.emit_clicked();
    spin_until(|| fixture.controller.model().session.is_none());
    spin_until(|| fixture.sessions.closes.load(Ordering::SeqCst) == 2);
    assert_eq!(fixture.sessions.rollbacks.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture.controller.model().status.label().as_str(),
        bookie_app_services::tr!("Session rolled back")
    );
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn closing_an_idle_session_clears_its_status() {
    let fixture = EditorFixture::new();
    fixture.controller.model().session_button.set_active(true);
    spin_until(|| fixture.controller.model().session.is_some());
    fixture.controller.model().session_button.set_active(false);
    spin_until(|| {
        fixture.sessions.closes.load(Ordering::SeqCst) == 1 && fixture.controller.model().run_button.is_sensitive()
    });

    assert_ne!(
        fixture.controller.model().status.label().as_str(),
        bookie_app_services::tr!("Closing session…")
    );
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn a_transaction_action_refuses_a_changed_connection_identity() {
    let fixture = EditorFixture::new();
    let id = fixture.open_transaction();
    fixture.database.close(fixture.connection_id);
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Run(RunMessage::SessionAction {
            session_id: id,
            commit: true,
        }))
        .unwrap();
    fixture.process_inputs();
    assert_eq!(fixture.sessions.commits.load(Ordering::SeqCst), 0);
    assert!(fixture.controller.model().session.is_some());
    assert!(!fixture.controller.model().transaction_actions.row.is_visible());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn the_results_panel_can_be_hidden_without_releasing_or_rerunning_its_result() {
    let fixture = EditorFixture::new();
    let window = gtk::Window::builder()
        .default_width(1000)
        .default_height(700)
        .child(fixture.controller.widget())
        .build();
    window.present();
    spin_until(|| fixture.controller.widget().height() > 0);
    assert!(
        fixture.controller.model().source_view.height() >= 160,
        "the initial editor must have usable height"
    );
    let toggle = descendants(fixture.controller.widget().upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::ToggleButton>().ok())
        .find(|button| {
            button
                .tooltip_text()
                .is_some_and(|tip| tip.starts_with("Show or hide query results"))
        })
        .expect("the editor needs a persistent Results control");
    fixture.controller.model().run_button.emit_clicked();
    let query = fixture.next_query();
    fixture.finish(query, success());
    let result = fixture.controller.model().results_holder.first_child().unwrap();
    toggle.emit_clicked();
    spin_until(|| !result.is_mapped());
    assert!(!toggle.is_active());
    assert_eq!(
        fixture.controller.model().results_holder.first_child(),
        Some(result.clone())
    );
    toggle.emit_clicked();
    spin_until(|| result.is_mapped());
    assert!(toggle.is_active());
    assert_eq!(fixture.controller.model().results_holder.first_child(), Some(result));
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
    assert!(fixture.requests.try_recv().is_err());
    window.destroy();
}

fn descendants(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut result = vec![root.clone()];
    let mut child = root.first_child();
    while let Some(widget) = child {
        result.extend(descendants(&widget));
        child = widget.next_sibling();
    }
    result
}

#[path = "panel_tests.rs"]
mod panel_tests;

#[path = "toolbar_operability_tests.rs"]
mod toolbar_operability_tests;

#[path = "error_navigation_tests.rs"]
mod error_navigation_tests;

#[test]
#[ignore = "requires an isolated GTK display"]
fn large_sql_buffers_pause_syntax_highlighting_and_resume_after_shrinking() {
    let fixture = EditorFixture::new();
    let buffer = fixture
        .controller
        .model()
        .source_view
        .buffer()
        .downcast::<sourceview5::Buffer>()
        .unwrap();
    let view = fixture.controller.model().source_view.clone();
    let large = "SELECT 1;\n".repeat(super::query_changes::MAX_SYNTAX_HIGHLIGHT_BYTES / 10 + 1);
    assert!(large.len() > super::query_changes::MAX_SYNTAX_HIGHLIGHT_BYTES);
    let language = sourceview5::LanguageManager::default().language("sql").unwrap();
    let initial_buffer = sourceview5::Buffer::with_language(&language);
    let highlight_during_initial_load = Arc::new(AtomicUsize::new(usize::MAX));
    let observed_highlight = highlight_during_initial_load.clone();
    let language_detached_during_initial_load = Arc::new(AtomicUsize::new(0));
    let observed_language = language_detached_during_initial_load.clone();
    initial_buffer.connect_changed(move |buffer| {
        observed_highlight.store(usize::from(buffer.is_highlight_syntax()), Ordering::SeqCst);
        observed_language.store(usize::from(buffer.language().is_none()), Ordering::SeqCst);
    });
    super::set_initial_sql_buffer_text(&initial_buffer, &large);
    assert_eq!(highlight_during_initial_load.load(Ordering::SeqCst), 0);
    assert_eq!(language_detached_during_initial_load.load(Ordering::SeqCst), 1);

    buffer.set_text(&large);

    spin_until(|| !buffer.is_highlight_syntax() && buffer.language().is_none() && view.tooltip_text().is_some());
    buffer.set_text("SELECT 1;");
    spin_until(|| buffer.is_highlight_syntax() && buffer.language().is_some() && view.tooltip_text().is_none());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn dropping_an_editor_releases_its_source_view_and_buffer() {
    adw::init().unwrap();
    let native = sourceview5::View::new();
    native.set_im_module(Some("simple"));
    let native_weak = native.downgrade();
    drop(native);
    spin_until(|| native_weak.upgrade().is_none());
    let mut fixture = EditorFixture::new();
    let _runtime = std::mem::replace(&mut fixture._runtime, tokio::runtime::Runtime::new().unwrap());
    let root = fixture.controller.widget().downgrade();
    let view = fixture.controller.model().source_view.downgrade();
    let buffer = fixture.controller.model().source_view.buffer().downgrade();
    let retired_buffer = fixture
        .controller
        .model()
        .source_view
        .buffer()
        .downcast::<sourceview5::Buffer>()
        .unwrap();
    assert!(retired_buffer.is_highlight_syntax());
    drop(fixture);
    let deadline = Instant::now() + Duration::from_secs(1);
    let context = gtk::glib::MainContext::default();
    while Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        !retired_buffer.is_highlight_syntax(),
        "closed editor still highlights its buffer"
    );
    assert!(
        retired_buffer.language().is_none(),
        "closed editor keeps its language engine"
    );
    drop(retired_buffer);
    assert!(root.upgrade().is_none(), "editor root remains alive");
    assert!(view.upgrade().is_none(), "editor view remains alive");
    assert!(buffer.upgrade().is_none(), "editor buffer remains alive");
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn closing_an_editor_releases_its_large_buffer_even_when_its_views_are_retained() {
    adw::init().unwrap();
    let mut fixture = EditorFixture::new();
    let _runtime = std::mem::replace(&mut fixture._runtime, tokio::runtime::Runtime::new().unwrap());
    let primary = fixture.controller.model().source_view.clone();
    let secondary = fixture.controller.model().split_view.secondary_view().clone();
    let buffer = primary.buffer();
    buffer.set_text(&"-- retained editor payload\n".repeat(25_000));
    let retired_buffer = buffer.downgrade();
    drop(buffer);

    drop(fixture);

    spin_until(|| retired_buffer.upgrade().is_none());
    assert_eq!(primary.buffer().char_count(), 0);
    assert_eq!(secondary.buffer().char_count(), 0);
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn closing_a_vim_editor_releases_both_views_and_its_buffer() {
    adw::init().unwrap();
    let mut fixture = EditorFixture::new();
    let _runtime = std::mem::replace(&mut fixture._runtime, tokio::runtime::Runtime::new().unwrap());
    let preferences = crate::services::preferences::Preferences {
        editor_vim_mode: true,
        ..Default::default()
    };
    let model = fixture.controller.model();
    super::apply_editor_preferences(&model.source_view, &preferences);
    super::apply_editor_preferences(model.split_view.secondary_view(), &preferences);
    let primary = model.source_view.downgrade();
    let secondary = model.split_view.secondary_view().downgrade();
    let buffer = model.source_view.buffer().downgrade();
    drop(model);

    drop(fixture);

    spin_until(|| primary.upgrade().is_none() && secondary.upgrade().is_none() && buffer.upgrade().is_none());
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn confirmed_session_rollbacks_retire_gutter_marks_and_stale_callbacks_do_not() {
    for commit_reply in [false, true] {
        let fixture = EditorFixture::new();
        let id = fixture.open_transaction();
        fixture.shortcut("<Primary>Return", false);
        let query = fixture.next_query();
        fixture.finish(query, success());
        fixture.process_inputs();
        let buffer = fixture
            .controller
            .model()
            .source_view
            .buffer()
            .downcast::<sourceview5::Buffer>()
            .unwrap();
        assert!(!buffer.source_marks_at_line(0, None).is_empty());
        fixture.controller.state().get_mut().model.ending_session_id = Some(id);
        let stale = Uuid::new_v4();
        fixture
            .controller
            .sender()
            .send(if commit_reply {
                SqlEditorInput::SessionCommitFinished {
                    session_id: stale,
                    result: Ok(bookie_core::SessionCommitOutcome::RolledBack),
                }
            } else {
                SqlEditorInput::SessionRollbackFinished {
                    session_id: stale,
                    result: Ok(()),
                }
            })
            .unwrap();
        fixture.process_inputs();
        assert!(!buffer.source_marks_at_line(0, None).is_empty());
        assert_eq!(fixture.controller.model().session.as_ref().unwrap().id, id);
        fixture
            .controller
            .sender()
            .send(if commit_reply {
                SqlEditorInput::SessionCommitFinished {
                    session_id: id,
                    result: Ok(bookie_core::SessionCommitOutcome::RolledBack),
                }
            } else {
                SqlEditorInput::SessionRollbackFinished {
                    session_id: id,
                    result: Ok(()),
                }
            })
            .unwrap();
        fixture.process_inputs();
        assert!(
            buffer.source_marks_at_line(0, None).is_empty(),
            "confirmed rollback left the prior run marker visible"
        );
    }
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn running_a_query_dismisses_the_visible_completion_popup() {
    let fixture = EditorFixture::new();
    let window = gtk::Window::builder()
        .default_width(1000)
        .default_height(700)
        .child(fixture.controller.widget())
        .build();
    window.present();
    let model = fixture.controller.model();
    let mut index = model.schema_index.borrow_mut();
    index.grammar = Some(bookie_core::sql_syntax::SqlGrammar::Sqlite);
    index.set_tables(vec!["customers".into()]);
    drop(index);
    let view = model.source_view.clone();
    drop(model);
    spin_until(|| view.is_mapped());
    view.grab_focus();
    spin_until(|| view.has_focus());
    view.buffer().set_text("SELECT * FROM cust");
    view.buffer().place_cursor(&view.buffer().end_iter());
    view.completion().show();
    let popup = || {
        descendants(view.upcast_ref())
            .into_iter()
            .find(|w| w.is::<gtk::Popover>() && w.has_css_class("completion"))
    };
    spin_until(|| popup().is_some_and(|p| p.is_visible()));
    fixture
        .controller
        .sender()
        .send(SqlEditorInput::Run(RunMessage::Run))
        .unwrap();
    let query = fixture.next_query();
    fixture.finish(query, success());
    spin_until(|| popup().is_none_or(|p| !p.is_visible()));
    view.grab_focus();
    spin_until(|| view.has_focus());
    view.completion().show();
    spin_until(|| popup().is_some_and(|p| p.is_visible()));
    let dialog = adw::AlertDialog::builder().heading("Export results").build();
    dialog.add_response("close", "Close");
    dialog.present(Some(&window));
    spin_until(|| dialog.is_visible());
    spin_until(|| popup().is_none_or(|p| !p.is_visible()));
    dialog.force_close();
    window.destroy();
}
