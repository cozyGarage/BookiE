use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{cell::RefCell, rc::Rc};

use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};

use crate::GridView;
use crate::sidebar_state::SidebarState;

pub(crate) const NARROW: f32 = SidebarState::NARROW_WINDOW - 60.0;
pub(crate) const MEDIUM: f32 = 900.0;
pub(crate) const WIDE: f32 = 1500.0;

pub(crate) fn add_rooted_grid(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut gpui::Window, &mut gpui::Context<GridView>) -> GridView + 'static,
) -> (Entity<GridView>, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let view_slot = Rc::new(RefCell::new(None));
    let capture_view = view_slot.clone();
    let (_root, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| build(window, cx));
        *capture_view.borrow_mut() = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let view = view_slot.borrow_mut().take().expect("the grid view was created");
    (view, cx)
}

pub(crate) fn until(
    view: &Entity<GridView>,
    cx: &mut VisualTestContext,
    what: &str,
    ready: impl FnMut(&GridView) -> bool,
) {
    until_entity(view, cx, what, ready);
}

pub(crate) fn until_with_context(
    view: &Entity<GridView>,
    cx: &mut VisualTestContext,
    what: &str,
    ready: impl Fn(&GridView, &gpui::App) -> bool,
) {
    const DEADLINE: Duration = Duration::from_secs(15);
    let (notify, mut notifications) = tokio::sync::mpsc::channel(1);
    let subscription = cx.update(|_, app| {
        app.observe(view, move |_, _| {
            let _ = notify.try_send(());
        })
    });
    let app = cx.cx.clone();
    let executor = cx.foreground_executor.clone();
    let timer = cx.executor().timer(DEADLINE);
    let view = view.clone();
    executor.block_test(async move {
        tokio::pin!(timer);
        loop {
            if view.read_with(&app, |view, app| ready(view, app)) {
                return;
            }
            tokio::select! {
                notification = notifications.recv() => {
                    if notification.is_none() {
                        panic!("{what} view dropped while waiting");
                    }
                }
                _ = &mut timer => panic!("{what} did not happen within {DEADLINE:?}"),
            }
        }
    });
    drop(subscription);
}

pub(crate) fn until_entity<T: 'static>(
    entity: &Entity<T>,
    cx: &mut VisualTestContext,
    what: &str,
    mut ready: impl FnMut(&T) -> bool,
) {
    const DEADLINE: Duration = Duration::from_secs(15);
    let (notify, mut notifications) = tokio::sync::mpsc::channel(1);
    let subscription = cx.update(|_, app| {
        app.observe(entity, move |_, _| {
            let _ = notify.try_send(());
        })
    });
    let app = cx.cx.clone();
    let executor = cx.foreground_executor.clone();
    let timer = cx.executor().timer(DEADLINE);
    executor.block_test(async move {
        tokio::pin!(timer);
        loop {
            if entity.read_with(&app, |entity, _| ready(entity)) {
                return;
            }
            tokio::select! {
                notification = notifications.recv() => {
                    if notification.is_none() {
                        panic!("{what} entity dropped while waiting");
                    }
                }
                _ = &mut timer => panic!("{what} did not happen within {DEADLINE:?}"),
            }
        }
    });
    drop(subscription);
}

pub(crate) struct Orders {
    _directory: tempfile::TempDir,
    path: PathBuf,
}

impl std::ops::Deref for Orders {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for Orders {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

pub(crate) fn orders() -> Orders {
    let directory = tempfile::tempdir().expect("a private test directory");
    let path = directory.path().join("orders.sqlite");
    std::fs::write(&path, include_bytes!("../../tests/fixtures/orders.sqlite")).expect("write the orders fixture");
    Orders {
        _directory: directory,
        path,
    }
}

const _: () = {
    use bookie_gpui::theme::size::{COMPACT_QUERY_WIDTH, STATUS_COMPACT_WIDTH};
    assert!(NARROW < SidebarState::NARROW_WINDOW && SidebarState::NARROW_WINDOW < MEDIUM);
    assert!(MEDIUM < STATUS_COMPACT_WIDTH && COMPACT_QUERY_WIDTH < WIDE);
};

#[test]
fn an_orders_copy_is_removed_with_its_guard() {
    let copy = orders();
    let path = copy.to_path_buf();
    assert!(path.is_file());
    drop(copy);
    assert!(!path.exists());
}
