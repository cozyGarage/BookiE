use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use bookie_app_services::read_session::{ConnectionLocation, ConnectionSummary};
use bookie_app_services::statement_history::RecentStatement;
use bookie_core::Environment;
use bookie_gpui::live::{LiveTable, Origin};
use bookie_gpui::shell::table_info;
use bookie_gpui::theme::size as ui_size;
use gpui::{
    AppContext, Context, Entity, HeadlessAppContext, IntoElement, ParentElement, Render, Styled, Window, div, point,
    px, rgb, size,
};
use gpui_kit::test::TestWindowExt;
use uuid::Uuid;

use crate::GridView;
use tokio::sync::Notify;

const WIDTH: f32 = 1280.0;
const HEIGHT: f32 = 800.0;
const DEADLINE: Duration = Duration::from_secs(20);

enum Step {
    Home,
    Table(&'static str),
    Selection,
    Query(&'static str),
    FilterRule(&'static str),
    Export(&'static str),
    Settings,
}

struct Scene {
    name: &'static str,
    theme: &'static str,
    step: Step,
}

const SCENES: &[Scene] = &[
    Scene {
        name: "selection",
        theme: "BookiE Light",
        step: Step::Selection,
    },
    Scene {
        name: "home",
        theme: "BookiE Light",
        step: Step::Home,
    },
    Scene {
        name: "table-light",
        theme: "BookiE Light",
        step: Step::Table("users"),
    },
    Scene {
        name: "table-dark",
        theme: "BookiE Dark",
        step: Step::Table("users"),
    },
    Scene {
        name: "query-dark",
        theme: "BookiE Dark",
        step: Step::Query(
            "SELECT p.id, p.title, u.display_name AS author, p.views, p.score, p.is_pinned\nFROM posts p\nJOIN users u ON u.id = p.author_id\nORDER BY p.score DESC",
        ),
    },
    Scene {
        name: "query-light",
        theme: "BookiE Light",
        step: Step::Query(
            "SELECT id, username, reputation, is_moderator, preferences\nFROM users\nORDER BY reputation DESC",
        ),
    },
    Scene {
        name: "filter-applied",
        theme: "BookiE Light",
        step: Step::FilterRule(
            "SELECT id, username, display_name, reputation, is_moderator\nFROM users\nORDER BY reputation DESC",
        ),
    },
    Scene {
        name: "export-dialog",
        theme: "BookiE Light",
        step: Step::Export("users"),
    },
    Scene {
        name: "settings-light",
        theme: "BookiE Light",
        step: Step::Settings,
    },
];

fn forum() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("a private screenshot directory");
    let path = directory.path().join("forum.sqlite");
    std::fs::write(&path, include_bytes!("../../tests/fixtures/forum.sqlite")).expect("write the forum fixture");
    (directory, path)
}

fn output_directory() -> PathBuf {
    std::env::var_os("BOOKIE_SCREENSHOT_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots"),
        PathBuf::from,
    )
}

fn settle(cx: &mut HeadlessAppContext, window: gpui::AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(window, |_, window, _| window.refresh())
        .expect("refresh");
    cx.run_until_parked();
}

fn wait_for(
    cx: &mut HeadlessAppContext,
    window: gpui::AnyWindowHandle,
    view: &Entity<GridView>,
    what: &str,
    ready: impl Fn(&GridView, &gpui::App) -> bool,
) {
    let changed = Arc::new(Notify::new());
    let notify = changed.clone();
    let _subscription = cx.update(|app| app.observe(view, move |_, _| notify.notify_one()));
    let executor = cx.foreground_executor.clone();
    let deadline = Instant::now() + DEADLINE;
    loop {
        cx.advance_clock(Duration::from_millis(100));
        settle(cx, window);
        if cx.update(|cx| ready(view.read(cx), cx)) {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "{what} did not happen within {DEADLINE:?}");
        let timeout = cx.background_executor.timer(remaining.min(Duration::from_secs(10)));
        let changed = changed.notified();
        let notified = executor.block_test(async move {
            tokio::select! {
                _ = changed => true,
                _ = timeout => false,
            }
        });
        assert!(
            notified || Instant::now() < deadline,
            "{what} did not happen within {DEADLINE:?}"
        );
    }
}

fn sample_connections() -> Vec<ConnectionSummary> {
    let now = chrono::Utc::now();
    vec![
        ConnectionSummary {
            id: Uuid::new_v4(),
            name: "Orders Primary".into(),
            driver_id: "postgres".into(),
            read_only: false,
            environment: Environment::Prod,
            color: Some("red".into()),
            group: None,
            tags: vec![],
            location: ConnectionLocation {
                host: "orders.internal".into(),
                port: 5432,
                database: "orders".into(),
                socket: None,
            },
            last_opened_at: Some(now - chrono::Duration::minutes(12)),
        },
        ConnectionSummary {
            id: Uuid::new_v4(),
            name: "Analytics Warehouse".into(),
            driver_id: "clickhouse".into(),
            read_only: true,
            environment: Environment::Staging,
            color: Some("orange".into()),
            group: None,
            tags: vec![],
            location: ConnectionLocation {
                host: "events.internal".into(),
                port: 8123,
                database: "telemetry".into(),
                socket: None,
            },
            last_opened_at: Some(now - chrono::Duration::hours(3)),
        },
        ConnectionSummary {
            id: Uuid::new_v4(),
            name: "Local DuckDB".into(),
            driver_id: "duckdb".into(),
            read_only: false,
            environment: Environment::Local,
            color: Some("teal".into()),
            group: None,
            tags: vec![],
            location: ConnectionLocation {
                host: String::new(),
                port: 0,
                database: "reporting.duckdb".into(),
                socket: None,
            },
            last_opened_at: Some(now - chrono::Duration::hours(6)),
        },
        ConnectionSummary {
            id: Uuid::new_v4(),
            name: "Session Cache".into(),
            driver_id: "redis".into(),
            read_only: false,
            environment: Environment::Dev,
            color: Some("green".into()),
            group: None,
            tags: vec![],
            location: ConnectionLocation {
                host: "127.0.0.1".into(),
                port: 6379,
                database: "0".into(),
                socket: None,
            },
            last_opened_at: Some(now - chrono::Duration::days(1)),
        },
    ]
}

fn sample_history() -> Vec<RecentStatement> {
    let now = SystemTime::now();
    vec![
        RecentStatement {
            query: "SELECT id, status, total_cents FROM orders WHERE created_at >= CURRENT_DATE ORDER BY id DESC"
                .into(),
            connection_name: "Orders Primary".into(),
            executed_at: now,
            duration_ms: Some(14),
            succeeded: true,
        },
        RecentStatement {
            query:
                "SELECT event_type, count() AS total FROM telemetry.page_views GROUP BY event_type ORDER BY total DESC"
                    .into(),
            connection_name: "Analytics Warehouse".into(),
            executed_at: now,
            duration_ms: Some(42),
            succeeded: true,
        },
        RecentStatement {
            query: "SELECT * FROM read_parquet('exports/*.parquet') LIMIT 100".into(),
            connection_name: "Local DuckDB".into(),
            executed_at: now,
            duration_ms: Some(9),
            succeeded: true,
        },
    ]
}

fn configure_home(cx: &mut HeadlessAppContext, window: gpui::AnyWindowHandle, view: &Entity<GridView>) {
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.connections = sample_connections();
            view.history = sample_history();
            view.sync_home_focus(window, cx);
            cx.notify();
        })
    })
    .expect("populate the home page");
}

fn run_query_and_wait(
    cx: &mut HeadlessAppContext,
    window: gpui::AnyWindowHandle,
    view: &Entity<GridView>,
    sql: &'static str,
) {
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value(sql, window, cx));
            view.run_query(cx);
        })
    })
    .expect("start the query");
    wait_for(cx, window, view, "the query result", |view, cx| {
        view.panel.running.is_none()
            && view.runs(cx).slots.last().is_some_and(|slot| {
                slot.failure.is_none()
                    && slot
                        .source
                        .as_ref()
                        .is_some_and(|source| source.total() > 0 && !source.is_partial())
            })
    });
}

fn apply_filter_rule_and_wait(
    cx: &mut HeadlessAppContext,
    window: gpui::AnyWindowHandle,
    view: &Entity<GridView>,
    sql: &'static str,
) {
    run_query_and_wait(cx, window, view, sql);
    let initial = cx.update(|cx| view.read(cx).dataset_count(cx));
    cx.update_window(window, |_, _, cx| {
        view.update(cx, |view, cx| {
            view.open_filter_rule_bar(cx);
            view.set_filter_column("reputation", cx);
            view.set_filter_operator(5, cx);
            if let Some(value) = view.filters(cx).rule.value.clone() {
                value.update(cx, |input, cx| input.set_content("12000", cx));
            }
            view.run_filter_rule(cx);
        })
    })
    .expect("apply rule filter");
    wait_for(cx, window, view, "filtered rows", |view, cx| {
        view.dataset_count(cx) < initial
    });
    cx.update_window(window, |_, _, cx| {
        view.update(cx, |view, cx| {
            view.open_filter_rule_bar(cx);
            view.set_filter_column("reputation", cx);
            view.set_filter_operator(5, cx);
            if let Some(value) = view.filters(cx).rule.value.clone() {
                value.update(cx, |input, cx| input.set_content("12000", cx));
            }
            cx.notify();
        })
    })
    .expect("reopen rule filter bar");
}

fn render_selection_scene(
    cx: &mut HeadlessAppContext,
    window: gpui::AnyWindowHandle,
    view: &Entity<GridView>,
    out: &Path,
) {
    use gpui::Focusable as _;
    cx.update_window(window, |_, window, _| window.activate_window())
        .expect("activate the virtual window");
    settle(cx, window);
    let mut editor_pixels = Vec::new();
    for (name, selection, editor_focused) in [
        ("focused", 10..16, true),
        ("unfocused", 10..16, false),
        ("unfocused-empty", 16..16, false),
    ] {
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| {
                view.tabs.open_query();
                view.sync_grid_owner(cx);
                let editor = view.sql_input(cx).update(cx, |editor, cx| {
                    editor.set_value("SELECT 1;\nCOMMIT;", window, cx);
                    editor.set_selected_range(selection.clone(), cx);
                    editor.focus_handle(cx)
                });
                let grid = view.table_focus(cx);
                window.focus(if editor_focused { &editor } else { &grid }, cx);
                assert_eq!(view.sql_input(cx).read(cx).selected_range(), selection);
                assert_eq!(editor.is_focused(window), editor_focused);
            });
        })
        .expect("set query selection and focus");
        settle(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert!(window.is_window_active());
            assert_eq!(
                view.read(cx).sql_input(cx).read(cx).focus_handle(cx).is_focused(window),
                editor_focused
            );
        })
        .expect("check focus after rendering");
        let image = cx.capture_screenshot(window).expect("render editor selection");
        let x = |coordinate| coordinate * image.width() as usize / WIDTH as usize;
        let y = |coordinate| coordinate * image.height() as usize / HEIGHT as usize;
        editor_pixels.push(
            image
                .rows()
                .skip(y(109))
                .take(y(174) - y(109))
                .flat_map(|row| row.skip(x(340)).take(x(710) - x(340)).copied())
                .collect::<Vec<_>>(),
        );
        image
            .save(out.join(format!("selection-{name}.png")))
            .expect("save editor selection");
    }
    assert!(
        editor_pixels[0] != editor_pixels[2],
        "focused selection must be visible"
    );
    assert!(
        editor_pixels[1] != editor_pixels[2],
        "retained selection must be visible"
    );
}

fn render(scene: &Scene, database: &Path, out: &Path, width: f32) {
    let width = if matches!(scene.step, Step::Selection) {
        WIDTH
    } else {
        width
    };
    let platform = gpui_platform::current_platform(true);
    let mut cx = HeadlessAppContext::with_platform(
        platform.text_system(),
        Arc::new(crate::assets::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::text_input::bind_keys(cx);
        crate::ui_theme::load_bundled_themes(cx);
        assert!(
            crate::picker::install_theme(scene.theme, cx),
            "{} is bundled",
            scene.theme
        );
    });
    let table = match scene.step {
        Step::Home | Step::Settings => None,
        Step::Table(name) | Step::Export(name) => Some(name),
        Step::Query(_) | Step::FilterRule(_) | Step::Selection => Some("posts"),
    }
    .map(|name| {
        Arc::new(
            LiveTable::load(&Origin::File(database.to_path_buf()), &table_info(name), 5_000).expect("load the table"),
        )
    });
    let slot = Rc::new(RefCell::new(None));
    let captured = slot.clone();
    let window = cx
        .open_window(size(px(width), px(HEIGHT)), move |window, cx| {
            let view = cx.new(|cx| match table {
                Some(table) => {
                    let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
                    view.attach_live(table, cx);
                    view
                }
                None => GridView::new_home(Instant::now(), window, cx),
            });
            *captured.borrow_mut() = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .expect("open the screenshot window")
        .into();
    let view = slot.borrow_mut().take().expect("the app view was created");
    settle(&mut cx, window);
    match scene.step {
        Step::Home => configure_home(&mut cx, window, &view),
        Step::Table(_) => {}
        Step::Selection => {
            render_selection_scene(&mut cx, window, &view, out);
            return;
        }
        Step::Query(sql) => run_query_and_wait(&mut cx, window, &view, sql),
        Step::FilterRule(sql) => apply_filter_rule_and_wait(&mut cx, window, &view, sql),
        Step::Export(_) => {
            cx.update_window(window, |_, _, cx| {
                view.update(cx, |view, cx| view.open_export_file_bar(cx))
            })
            .expect("open export dialog");
        }
        Step::Settings => {
            cx.update_window(window, |_, _, cx| {
                view.update(cx, |view, cx| {
                    view.tabs.open_settings();
                    cx.notify();
                })
            })
            .expect("open settings");
        }
    }
    settle(&mut cx, window);
    let image = cx.capture_screenshot(window).expect("render the window");
    image
        .save(out.join(format!("{}.png", scene.name)))
        .expect("save the screenshot");
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "headless AppKit tests require the main thread")]
fn list_row_hover_is_distinct_from_keyboard_selection() {
    const WIDTH: f32 = 900.0;
    const HEIGHT: f32 = 800.0;
    let theme = crate::Theme::dark();
    let platform = gpui_platform::current_platform(true);
    let mut cx = HeadlessAppContext::with_platform(
        platform.text_system(),
        Arc::new(crate::assets::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
    });

    let window = cx
        .open_window(size(px(WIDTH), px(HEIGHT)), move |window, cx| {
            let view = cx.new(|_| PaletteRowProbe(theme));
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .expect("open the virtual window")
        .into();
    settle(&mut cx, window);

    cx.update_window(window, |_, window, cx| {
        window.simulate_mouse_move(point(px(ui_size::CONTROL_RADIUS), px(ui_size::SMALL_CONTROL * 1.5)), cx);
        window.render_frame(cx);
    })
    .expect("hover the second row");
    cx.run_until_parked();
    let image = cx.capture_screenshot(window).expect("capture the GPUI frame");
    let sample = |x: f32, y: f32| {
        let x = (x / WIDTH * image.width() as f32).round() as u32;
        let y = (y / HEIGHT * image.height() as f32).round() as u32;
        let pixel = image.get_pixel(x, y).0;
        [pixel[0], pixel[1], pixel[2]]
    };
    let color = |value: u32| [(value >> 16) as u8, (value >> 8) as u8, value as u8];

    assert_eq!(
        sample(ui_size::CONTROL_RADIUS, ui_size::SMALL_CONTROL / 2.0),
        color(theme.accent),
        "keyboard selection remains visible"
    );
    assert_eq!(
        sample(ui_size::CONTROL_RADIUS, ui_size::SMALL_CONTROL * 1.5),
        color(theme.active_row),
        "the command row under the pointer has a visible hover fill"
    );
}

struct PaletteRowProbe(crate::Theme);

impl Render for PaletteRowProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = self.0;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme.popover))
            .child(
                crate::surfaces::list_row("palette-command-row-0", "Keyboard selection", true, theme)
                    .h(px(ui_size::SMALL_CONTROL)),
            )
            .child(
                crate::surfaces::list_row("palette-command-row-1", "Pointer hover", false, theme)
                    .h(px(ui_size::SMALL_CONTROL)),
            )
    }
}

#[test]
#[ignore = "renders PNGs with a GPU or lavapipe; run scripts/gpui-screenshots.sh"]
fn render_documentation_screenshots() {
    let width = match std::env::var("BOOKIE_SCREENSHOT_WIDTH").as_deref() {
        Err(std::env::VarError::NotPresent) => WIDTH,
        Ok("760") => 760.0,
        Ok("1500") => 1500.0,
        _ => panic!("BOOKIE_SCREENSHOT_WIDTH must be 760 or 1500 when set"),
    };
    let (_directory, database) = forum();
    let out = output_directory();
    std::fs::create_dir_all(&out).expect("create the screenshot directory");
    for scene in SCENES {
        render(scene, &database, &out, width);
    }
}
