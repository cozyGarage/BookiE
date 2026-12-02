use crate::surfaces::{ButtonKind, ConfirmDialog, button, confirm_dialog};
use crate::*;

pub(crate) enum PendingReplace {
    Place(String),
    Run {
        sql: String,
        params: Vec<bookie_core::Value>,
    },
}

impl PendingReplace {
    fn sql(&self) -> &str {
        match self {
            PendingReplace::Place(sql) | PendingReplace::Run { sql, .. } => sql,
        }
    }
}

impl GridView {
    pub(crate) fn query_editor_blocks_external_sql(&self, cx: &App) -> bool {
        let current = self.sql_input.read(cx).value();
        let unchanged_activity = self.search.sql_file.activity_sql.as_deref() == Some(current.as_ref());
        self.tabs.items.contains(&bookie_gpui::shell::Tab::Query) && !current.is_empty() && !unchanged_activity
    }

    pub(crate) fn open_or_ask_external_sql(
        &mut self,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.query_editor_blocks_external_sql(cx) {
            self.ask_to_replace_query(PendingReplace::Place(sql), cx);
            return false;
        }
        self.open_external_sql(sql, window, cx)
    }

    pub(crate) fn ask_to_replace_query(&mut self, pending: PendingReplace, cx: &mut Context<Self>) {
        self.replace_query_confirm = Some(pending);
        self.status = "The query editor is not empty; replace it or keep it".into();
        cx.notify();
    }

    pub(crate) fn confirm_replace_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.replace_query_confirm.take() else {
            return;
        };
        self.set_sql_text("", window, cx);
        match pending {
            PendingReplace::Place(sql) => {
                self.open_external_sql(sql, window, cx);
            }
            PendingReplace::Run { sql, params } => {
                if self.show_run_sql(&sql, &params, cx) {
                    self.run_sql_with(sql, params, cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn keep_query_editor(&mut self, cx: &mut Context<Self>) {
        if self.replace_query_confirm.take().is_some() {
            self.status = "Kept the query in the editor".into();
        }
        cx.notify();
    }

    pub(crate) fn replace_query_overlay(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let pending = self.replace_query_confirm.as_ref()?;
        let dialog = ConfirmDialog {
            id: "replace-query-confirm",
            title: "Replace the query in the editor?".into(),
            body: "The editor has text that is not saved anywhere else. Replacing it discards that text.".into(),
            sql: Some(pending.sql().to_owned().into()),
        };
        let actions = vec![
            button(ButtonKind::Destructive, "confirm-replace-query", "Replace", theme)
                .debug_selector(|| "confirm-replace-query".into())
                .on_click(cx.listener(|this, _, window, cx| this.confirm_replace_query(window, cx))),
            button(ButtonKind::Ghost, "keep-query", "Keep my query", theme)
                .debug_selector(|| "keep-query".into())
                .on_click(cx.listener(|this, _, _, cx| this.keep_query_editor(cx))),
        ];
        Some(confirm_dialog(dialog, actions, theme))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;

    fn occupied(view: &Entity<GridView>, cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.tabs.open_query();
                view.sync_grid_owner();
                view.set_sql_text("SELECT 'unsaved'", window, cx);
            })
        });
    }

    #[gpui::test]
    fn history_reuse_asks_before_replacing_an_open_query(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        occupied(&view, cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.reuse_statement("SELECT 1", window, cx)));
        view.read_with(cx, |view, cx| {
            assert!(view.replace_query_confirm.is_some());
            assert_eq!(view.sql_input.read(cx).value(), "SELECT 'unsaved'");
        });
        cx.update(|window, cx| view.update(cx, |view, cx| view.confirm_replace_query(window, cx)));
        view.read_with(cx, |view, cx| {
            assert!(view.replace_query_confirm.is_none());
            assert_eq!(view.sql_input.read(cx).value(), "SELECT 1");
        });
    }

    #[gpui::test]
    fn keeping_the_query_discards_the_pending_replacement(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        occupied(&view, cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.load_favorite("SELECT 2", window, cx)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.keep_query_editor(cx)));
        view.read_with(cx, |view, cx| {
            assert!(view.replace_query_confirm.is_none());
            assert_eq!(view.sql_input.read(cx).value(), "SELECT 'unsaved'");
        });
    }

    #[gpui::test]
    fn a_foreign_key_run_asks_first_and_keeps_params_when_confirmed(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        occupied(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert!(!view.show_run_sql("SELECT ?", &[bookie_core::Value::Int(3)], cx));
                assert!(matches!(view.replace_query_confirm, Some(PendingReplace::Run { .. })));
            })
        });
    }

    #[gpui::test]
    fn the_dialog_shows_and_escape_or_a_click_resolves_it(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        occupied(&view, cx);
        let ask = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| view.reuse_statement("SELECT 1", window, cx));
                window.render_frame(cx);
            });
        };
        ask(cx);
        assert!(cx.debug_bounds("replace-query-confirm-dialog").is_some());
        assert_eq!(
            view.read_with(cx, |view, _| view.top_surface()),
            Some(crate::ui::keys::Surface::ReplaceQuery)
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.replace_query_confirm.is_none());
            assert_eq!(view.sql_input.read(cx).value(), "SELECT 'unsaved'");
        });
        ask(cx);
        let replace = cx.debug_bounds("confirm-replace-query");
        assert!(replace.is_some());
        cx.simulate_click(
            replace.map(|bounds| bounds.center()).unwrap_or_default(),
            Default::default(),
        );
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.replace_query_confirm.is_none());
            assert_eq!(view.sql_input.read(cx).value(), "SELECT 1");
        });
    }
}
