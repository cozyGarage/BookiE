use bookie_app_services::service_runtime::block_on;
use std::time::SystemTime;

use bookie_app_services::statement_history::{self, HistoryQuery, HistoryRow, StatusFilter, TimeWindow};
use bookie_gpui::theme::{Theme, size};
use gpui::{Context, Div, Entity, Window, div, prelude::*, px, rgb};

use gpui_kit::TestSupportExt as _;

use crate::GridView;
use crate::assets::icon;
use crate::connection_form::choice_row;
use crate::surfaces::{
    Bar, ButtonKind, ListState, button, icon_button, list_row, list_state, segment, toggle_icon_button, truncated,
};
use crate::text_input::{InputEvent, TextInput};

static PRUNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const PAGE_LIMIT: usize = 200;

pub(crate) struct HistoryPage {
    pub search: Entity<TextInput>,
    pub status: StatusFilter,
    pub window: TimeWindow,
    pub rows: Vec<HistoryRow>,
    pub load: HistoryLoad,
    pub confirm_clear: bool,
    requests: crate::Ticket,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum HistoryLoad {
    #[default]
    Loading,
    Ready,
    Failed(String),
}

pub(crate) fn history_state(load: &HistoryLoad, empty: bool) -> Option<ListState<'_>> {
    match load {
        HistoryLoad::Loading if empty => Some(ListState::Loading("Loading history…")),
        HistoryLoad::Failed(message) => Some(ListState::Failed(message)),
        _ if empty => Some(ListState::Empty("No statements match")),
        _ => None,
    }
}

impl HistoryPage {
    pub fn new(cx: &mut Context<GridView>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search statements", cx));
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Changed) {
                this.reload_history_page(cx);
            }
        })
        .detach();
        Self {
            search,
            status: StatusFilter::All,
            window: TimeWindow::Any,
            rows: Vec::new(),
            load: HistoryLoad::Loading,
            confirm_clear: false,
            requests: crate::Ticket::new(),
        }
    }
}

pub(crate) fn ago(seconds: u64) -> String {
    match seconds {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=86399 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86400),
    }
}

fn meta(row: &HistoryRow, display_connection: &str) -> String {
    let elapsed = SystemTime::now()
        .duration_since(row.executed_at)
        .map_or(0, |elapsed| elapsed.as_secs());
    let took = row.duration_ms.map_or(String::new(), |ms| {
        format!(
            " · {}",
            bookie_gpui::messages::format_elapsed(std::time::Duration::from_millis(ms.max(0).unsigned_abs()))
        )
    });
    format!("{display_connection}{took} · {}", ago(elapsed))
}

fn pinned_first(mut rows: Vec<HistoryRow>) -> Vec<HistoryRow> {
    rows.sort_by_key(|row| !row.pinned);
    rows
}

impl GridView {
    pub(crate) fn reload_history(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let recent = cx
                .background_executor()
                .spawn(async move {
                    block_on(async {
                        if !PRUNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            let _ = statement_history::prune().await;
                        }
                        statement_history::recent(8).await
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(recent) = recent {
                    this.history = recent;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn reload_history_page(&mut self, cx: &mut Context<Self>) {
        let generation = self.history_page.requests.next();
        let query = HistoryQuery {
            text: self.history_page.search.read(cx).content().to_string(),
            status: self.history_page.status,
            window: self.history_page.window,
            limit: PAGE_LIMIT,
            ..HistoryQuery::default()
        };
        cx.spawn(async move |this, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move { block_on(statement_history::search(query)) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.history_page.requests.is_current(generation) {
                    return;
                }
                match rows {
                    Ok(rows) => {
                        this.history_page.rows = pinned_first(rows);
                        this.history_page.load = HistoryLoad::Ready;
                    }
                    Err(message) => this.history_page.load = HistoryLoad::Failed(message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn change_history(
        &mut self,
        work: impl std::future::Future<Output = Result<(), String>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { block_on(work) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(message) = done {
                    this.status = message;
                }
                this.reload_history_page(cx);
                this.reload_history(cx);
            });
        })
        .detach();
    }

    pub(crate) fn ask_clear_history(&mut self, cx: &mut Context<Self>) {
        self.history_page.confirm_clear = true;
        cx.notify();
    }

    pub(crate) fn keep_history(&mut self, cx: &mut Context<Self>) {
        self.history_page.confirm_clear = false;
        cx.notify();
    }

    pub(crate) fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.history_page.confirm_clear = false;
        self.status = "Cleared the history except pinned statements".into();
        self.change_history(async { statement_history::clear_unpinned().await.map(drop) }, cx);
    }

    fn history_clear_row(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let row = div().flex().items_center().gap_2();
        if self.history_page.confirm_clear {
            return row
                .child(
                    div()
                        .text_color(rgb(theme.muted_foreground))
                        .child("Delete every statement that is not pinned? Pinned ones stay."),
                )
                .child(
                    button(ButtonKind::Destructive, "history-clear-confirm", "Delete", theme)
                        .on_click(cx.listener(|this, _, _, cx| this.clear_history(cx))),
                )
                .child(
                    button(ButtonKind::Ghost, "history-clear-keep", "Keep", theme)
                        .on_click(cx.listener(|this, _, _, cx| this.keep_history(cx))),
                );
        }
        row.child(
            button(ButtonKind::Ghost, "history-clear", "Clear history…", theme)
                .on_click(cx.listener(|this, _, _, cx| this.ask_clear_history(cx))),
        )
    }

    pub(crate) fn reuse_statement(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_or_ask_external_sql(query.to_owned(), window, cx);
        cx.notify();
    }

    fn history_status_chip(
        &self,
        id: &'static str,
        label: &'static str,
        status: StatusFilter,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> crate::surfaces::Button {
        segment(id, label, self.history_page.status == status, theme).on_click(cx.listener(move |this, _, _, cx| {
            this.history_page.status = status;
            this.reload_history_page(cx);
        }))
    }

    fn history_window_chip(
        &self,
        id: &'static str,
        label: &'static str,
        window: TimeWindow,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> crate::surfaces::Button {
        segment(id, label, self.history_page.window == window, theme).on_click(cx.listener(move |this, _, _, cx| {
            this.history_page.window = window;
            this.reload_history_page(cx);
        }))
    }

    fn history_row(
        &self,
        index: usize,
        row: &HistoryRow,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (id, pinned, query) = (row.id, row.pinned, row.query.clone());
        let dot = if row.succeeded {
            theme.success
        } else {
            theme.destructive
        };
        let pin = toggle_icon_button(
            ("history-pin", index),
            "pin",
            if pinned { "Unpin" } else { "Pin" },
            pinned,
            Bar::Small,
            theme,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.change_history(statement_history::set_pinned(id, !pinned), cx);
        }));
        let copy_text = row.query.clone();
        let copy = icon_button(("history-copy", index), "copy", "Copy SQL", theme).on_click(cx.listener(
            move |this, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()));
                this.status = "Copied the statement".into();
                cx.notify();
            },
        ));
        let delete = icon_button(("history-delete", index), "trash-2", "Delete", theme)
            .on_click(cx.listener(move |this, _, _, cx| this.change_history(statement_history::delete(id), cx)));
        let preview = self.statement_preview_for_display(&row.query);
        let connection = self.privacy_text(&row.connection_name, "Connection");
        list_row(("history-row", index), preview.clone(), false, theme)
            .h(px(size::LIST_ROW))
            .child(icon(if row.succeeded { "circle" } else { "x" }, dot))
            .child(
                div()
                    .id(("history-statement", index))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| this.reuse_statement(&query, window, cx)))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        truncated(("history-sql", index), preview)
                            .text_size(px(size::TEXT_SMALL))
                            .font_family("monospace"),
                    )
                    .child(
                        truncated(("history-meta", index), meta(row, connection))
                            .text_size(px(size::TEXT_SMALL))
                            .text_color(rgb(theme.muted_foreground)),
                    ),
            )
            .child(copy)
            .child(pin)
            .child(delete)
            .test_support()
    }

    pub(crate) fn history_page(&mut self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let rows: Vec<_> = self
            .history_page
            .rows
            .clone()
            .iter()
            .enumerate()
            .map(|(index, row)| self.history_row(index, row, theme, cx))
            .collect();
        let filters = choice_row(
            theme,
            "Show",
            vec![
                self.history_status_chip("history-all", "All", StatusFilter::All, theme, cx),
                self.history_status_chip("history-ok", "Succeeded", StatusFilter::Succeeded, theme, cx),
                self.history_status_chip("history-failed", "Failed", StatusFilter::Failed, theme, cx),
                self.history_status_chip("history-cancelled", "Canceled", StatusFilter::Cancelled, theme, cx),
            ],
        );
        let windows = choice_row(
            theme,
            "When",
            vec![
                self.history_window_chip("history-any", "Any time", TimeWindow::Any, theme, cx),
                self.history_window_chip("history-day", "24 hours", TimeWindow::Day, theme, cx),
                self.history_window_chip("history-week", "7 days", TimeWindow::Week, theme, cx),
                self.history_window_chip("history-month", "30 days", TimeWindow::Month, theme, cx),
            ],
        );
        let body = match history_state(&self.history_page.load, rows.is_empty()) {
            Some(ListState::Failed(message)) => list_state(
                ListState::Failed(self.privacy_text(message, "Could not read history")),
                theme,
            ),
            Some(state) => list_state(state, theme),
            None => div().flex().flex_col().gap_1().children(rows),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .bg(rgb(theme.background))
            .child(div().h(px(size::FORM_CONTROL)).child(self.history_page.search.clone()))
            .child(filters)
            .child(windows)
            .child(self.history_clear_row(theme, cx))
            .child(
                div()
                    .id("history-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pinned: bool) -> HistoryRow {
        HistoryRow {
            id: 1,
            query: "SELECT 1".into(),
            connection_name: "demo".into(),
            executed_at: SystemTime::now(),
            duration_ms: Some(3),
            succeeded: true,
            pinned,
        }
    }

    #[gpui::test]
    fn privacy_masks_history_preview_without_rewriting_the_record(cx: &mut gpui::TestAppContext) {
        use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};

        let (view, cx) = crate::ui_tests::open(cx);
        let mut fixture = row(false);
        fixture.query = "SELECT private_catalog".into();
        fixture.connection_name = "fixture-user@private-db.example".into();
        view.update(cx, |view, cx| {
            view.tabs.open_history();
            view.history_page.load = HistoryLoad::Ready;
            view.history_page.rows = vec![fixture.clone()];
            cx.notify();
        });
        for private in [false, true, false] {
            view.update(cx, |view, cx| {
                view.privacy_mode = private;
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.render_frame(cx);
                assert_eq!(window.try_find_by_label("SELECT private_catalog").is_some(), !private);
            });
        }
        view.read_with(cx, |view, _| {
            assert_eq!(view.history_page.rows[0].query, fixture.query);
            assert_eq!(view.history_page.rows[0].connection_name, fixture.connection_name);
        });
    }

    #[test]
    fn the_history_list_says_when_it_is_loading_failed_or_empty() {
        assert_eq!(
            history_state(&HistoryLoad::Loading, true),
            Some(ListState::Loading("Loading history…"))
        );
        assert_eq!(history_state(&HistoryLoad::Loading, false), None);
        assert_eq!(
            history_state(&HistoryLoad::Failed("disk full".into()), false),
            Some(ListState::Failed("disk full"))
        );
        assert_eq!(
            history_state(&HistoryLoad::Ready, true),
            Some(ListState::Empty("No statements match"))
        );
        assert_eq!(history_state(&HistoryLoad::Ready, false), None);
    }

    #[test]
    fn a_run_under_a_millisecond_or_over_a_second_reads_honestly() {
        let mut fast = row(false);
        fast.duration_ms = Some(0);
        assert!(
            meta(&fast, &fast.connection_name).contains("<1 ms"),
            "{}",
            meta(&fast, &fast.connection_name)
        );
        let mut slow = row(false);
        slow.duration_ms = Some(1_500);
        assert!(
            meta(&slow, &slow.connection_name).contains("1.50 s"),
            "{}",
            meta(&slow, &slow.connection_name)
        );
        let mut unknown = row(false);
        unknown.duration_ms = None;
        assert!(
            !meta(&unknown, &unknown.connection_name).contains(" ms")
                && !meta(&unknown, &unknown.connection_name).contains(" s ·"),
            "{}",
            meta(&unknown, &unknown.connection_name)
        );
    }

    #[test]
    fn elapsed_time_reads_in_the_largest_whole_unit() {
        assert_eq!(ago(5), "just now");
        assert_eq!(ago(120), "2 min ago");
        assert_eq!(ago(7200), "2 h ago");
        assert_eq!(ago(200_000), "2 d ago");
    }

    #[test]
    fn pinned_statements_come_first_and_keep_their_order() {
        let mut older = row(false);
        older.id = 2;
        let rows = pinned_first(vec![row(false), older, {
            let mut pinned = row(true);
            pinned.id = 3;
            pinned
        }]);
        assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), vec![3, 1, 2]);
    }

    #[test]
    fn a_row_says_where_how_long_and_when() {
        assert_eq!(meta(&row(false), "demo"), "demo · 3 ms · just now");
    }

    #[gpui::test]
    fn clearing_history_asks_first_and_keep_changes_nothing(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert!(!view.history_page.confirm_clear);
                view.ask_clear_history(cx);
                assert!(view.history_page.confirm_clear, "the first click only asks");
                view.keep_history(cx);
                assert!(!view.history_page.confirm_clear);
                assert!(!view.status.contains("Cleared"), "{}", view.status);
                view.ask_clear_history(cx);
                view.clear_history(cx);
                assert!(!view.history_page.confirm_clear);
                assert_eq!(view.status, "Cleared the history except pinned statements");
            })
        });
        cx.run_until_parked();
    }
}
