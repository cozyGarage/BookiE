use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bookie_gpui::live::{LiveTable, Origin};
use bookie_gpui::shell::table_info;
use gpui::{AppContext, Entity, HeadlessAppContext, px, size};

use crate::GridView;

const WIDTH: f32 = 1280.0;
const HEIGHT: f32 = 800.0;
const DEADLINE: Duration = Duration::from_secs(20);

enum Step {
    Home,
    Table(&'static str),
    Selection,
    Query(&'static str),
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
    ready: impl Fn(&GridView) -> bool,
) {
    let deadline = Instant::now() + DEADLINE;
    loop {
        cx.advance_clock(Duration::from_millis(100));
        settle(cx, window);
        if cx.update(|cx| ready(view.read(cx))) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} did not happen within {DEADLINE:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn render(scene: &Scene, database: &Path, out: &Path) {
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
        Step::Home => None,
        Step::Table(name) => Some(name),
        Step::Query(_) | Step::Selection => Some("posts"),
    }
    .map(|name| {
        Arc::new(
            LiveTable::load(&Origin::File(database.to_path_buf()), &table_info(name), 5_000).expect("load the table"),
        )
    });
    let slot = Rc::new(RefCell::new(None));
    let captured = slot.clone();
    let window = cx
        .open_window(size(px(WIDTH), px(HEIGHT)), move |window, cx| {
            let view = cx.new(|cx| match table {
                Some(table) => {
                    let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
                    view.attach_live(table);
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
    if matches!(scene.step, Step::Selection) {
        use gpui::Focusable as _;
        cx.update_window(window, |_, window, _| window.activate_window())
            .expect("activate the virtual window");
        settle(&mut cx, window);
        let mut editor_pixels = Vec::new();
        for (name, selection, editor_focused) in [
            ("focused", 10..16, true),
            ("unfocused", 10..16, false),
            ("unfocused-empty", 16..16, false),
        ] {
            cx.update_window(window, |_, window, cx| {
                view.update(cx, |view, cx| {
                    view.tabs.open_query();
                    view.sync_grid_owner();
                    let editor = view.sql_input.update(cx, |editor, cx| {
                        editor.set_value("SELECT 1;\nCOMMIT;", window, cx);
                        editor.set_selected_range(selection.clone(), cx);
                        editor.focus_handle(cx)
                    });
                    window.focus(if editor_focused { &editor } else { &view.focus }, cx);
                    assert_eq!(view.sql_input.read(cx).selected_range(), selection);
                    assert_eq!(editor.is_focused(window), editor_focused);
                });
            })
            .expect("set query selection and focus");
            settle(&mut cx, window);
            cx.update_window(window, |_, window, cx| {
                assert!(window.is_window_active());
                assert_eq!(
                    view.read(cx).sql_input.read(cx).focus_handle(cx).is_focused(window),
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
        return;
    }
    if let Step::Query(sql) = scene.step {
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| {
                view.tabs.open_query();
                view.sync_grid_owner();
                view.sql_input.update(cx, |input, cx| input.set_value(sql, window, cx));
                view.run_query(cx);
            })
        })
        .expect("start the query");
        wait_for(&mut cx, window, &view, "the query result", |view| {
            view.panel.running.is_none()
                && view.run_tabs.slots.last().is_some_and(|slot| {
                    slot.failure.is_none()
                        && slot
                            .source
                            .as_ref()
                            .is_some_and(|source| source.total() > 0 && !source.is_partial())
                })
        });
    }
    settle(&mut cx, window);
    let image = cx.capture_screenshot(window).expect("render the window");
    image
        .save(out.join(format!("{}.png", scene.name)))
        .expect("save the screenshot");
}

#[test]
#[ignore = "renders PNGs with a GPU or lavapipe; run scripts/gpui-screenshots.sh"]
fn render_documentation_screenshots() {
    let (_directory, database) = forum();
    let out = output_directory();
    std::fs::create_dir_all(&out).expect("create the screenshot directory");
    for scene in SCENES {
        render(scene, &database, &out);
    }
}
