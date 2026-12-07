use crate::surfaces::{ButtonKind, ConfirmDialog, button, confirm_dialog};
use crate::*;

pub(crate) enum FollowUp {
    Nothing,
    ClosePeek,
    Status(String),
}

pub(crate) enum PendingReplace {
    Place {
        sql: String,
        then: FollowUp,
    },
    Run {
        sql: String,
        params: Vec<bookie_core::Value>,
        session: std::sync::Arc<bookie_gpui::live::LiveSession>,
        then: FollowUp,
    },
}

impl PendingReplace {
    fn sql(&self) -> &str {
        match self {
            PendingReplace::Place { sql, .. } | PendingReplace::Run { sql, .. } => sql,
        }
    }
}

impl GridView {
    pub(crate) fn query_editor_blocks_external_sql(&self, cx: &App) -> bool {
        let current = self.sql_input(cx).read(cx).value();
        let unchanged_activity = self.search.sql_file.activity_sql.as_deref() == Some(current.as_ref());
        self.tabs.items.contains(&bookie_gpui::shell::Tab::Query) && !current.is_empty() && !unchanged_activity
    }

    pub(crate) fn open_or_ask_external_sql(
        &mut self,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.open_or_ask_external_sql_then(sql, FollowUp::Nothing, window, cx)
    }

    pub(crate) fn open_or_ask_external_sql_then(
        &mut self,
        sql: String,
        then: FollowUp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.query_editor_blocks_external_sql(cx) {
            self.ask_to_replace_query(PendingReplace::Place { sql, then }, cx);
            return false;
        }
        let opened = self.open_external_sql(sql, window, cx);
        if opened {
            self.apply_follow_up(then);
        }
        opened
    }

    pub(crate) fn run_or_ask(
        &mut self,
        sql: String,
        params: Vec<bookie_core::Value>,
        then: FollowUp,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.live.clone() else {
            self.status = "Open a connection first".into();
            cx.notify();
            return;
        };
        if self.query_editor_blocks_external_sql(cx) {
            self.ask_to_replace_query(
                PendingReplace::Run {
                    sql,
                    params,
                    session,
                    then,
                },
                cx,
            );
            return;
        }
        self.run_now(sql, params, then, cx);
    }

    fn run_now(&mut self, sql: String, params: Vec<bookie_core::Value>, then: FollowUp, cx: &mut Context<Self>) {
        if self.show_run_sql(&sql, &params) {
            self.run_sql_with(sql, params, cx);
            self.apply_follow_up(then);
        }
    }

    fn apply_follow_up(&mut self, then: FollowUp) {
        match then {
            FollowUp::Nothing => {}
            FollowUp::ClosePeek => self.clear_fk_peek(),
            FollowUp::Status(status) => self.status = status,
        }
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
        match pending {
            PendingReplace::Place { sql, then } => {
                self.set_sql_text("", window, cx);
                if self.open_external_sql(sql, window, cx) {
                    self.apply_follow_up(then);
                }
            }
            PendingReplace::Run {
                sql,
                params,
                session,
                then,
            } => {
                let unchanged = self
                    .live
                    .as_ref()
                    .is_some_and(|live| std::sync::Arc::ptr_eq(live, &session));
                if !unchanged {
                    self.status = "The connection changed, so the query was not run and your text was kept".into();
                } else {
                    self.set_sql_text("", window, cx);
                    self.run_now(sql, params, then, cx);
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
            sql: Some(self.privacy_text(pending.sql(), "Statement hidden").to_owned().into()),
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
                view.sync_grid_owner(cx);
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
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'unsaved'");
        });
        cx.update(|window, cx| view.update(cx, |view, cx| view.confirm_replace_query(window, cx)));
        view.read_with(cx, |view, cx| {
            assert!(view.replace_query_confirm.is_none());
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 1");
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
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'unsaved'");
        });
    }

    #[gpui::test]
    fn a_foreign_key_run_asks_first_and_keeps_params_when_confirmed(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
        occupied(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.run_or_ask(
                    "SELECT ?".into(),
                    vec![bookie_core::Value::Int(3)],
                    FollowUp::Status("2 foreign keys match".into()),
                    cx,
                );
                assert!(matches!(view.replace_query_confirm, Some(PendingReplace::Run { .. })));
            })
        });
        cx.update(|window, cx| view.update(cx, |view, cx| view.confirm_replace_query(window, cx)));
        view.read_with(cx, |view, cx| {
            assert!(view.replace_query_confirm.is_none());
            assert_eq!(
                view.sql_input(cx).read(cx).value(),
                "SELECT 3",
                "the editor shows the run with its params"
            );
            assert_eq!(
                view.status, "2 foreign keys match",
                "the follow-up status survives the confirm path"
            );
        });
    }

    #[gpui::test]
    fn with_no_connection_nothing_is_asked_and_nothing_is_lost(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        occupied(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert!(view.live.is_none());
                view.run_or_ask("SELECT 1".into(), Vec::new(), FollowUp::Nothing, cx);
            })
        });
        view.read_with(cx, |view, cx| {
            assert!(
                view.replace_query_confirm.is_none(),
                "no dialog for a run that cannot happen"
            );
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'unsaved'");
            assert_eq!(view.status, "Open a connection first");
        });
    }

    #[gpui::test]
    fn a_connection_change_before_replace_keeps_the_text_and_runs_nothing(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
        occupied(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.run_or_ask("SELECT 1".into(), Vec::new(), FollowUp::Nothing, cx);
                assert!(view.replace_query_confirm.is_some());
                view.live = None;
            })
        });
        cx.update(|window, cx| view.update(cx, |view, cx| view.confirm_replace_query(window, cx)));
        view.read_with(cx, |view, cx| {
            assert!(view.replace_query_confirm.is_none());
            assert_eq!(
                view.sql_input(cx).read(cx).value(),
                "SELECT 'unsaved'",
                "the user's text is not wiped"
            );
            assert!(view.status.contains("connection changed"), "{}", view.status);
        });
    }

    #[gpui::test]
    fn a_confirmed_run_from_the_peek_closes_the_peek(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
        occupied(&view, cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.fk_peek = Some(crate::fk_peek_ui::FkPeekState {
                    table: "customers".into(),
                    fields: Vec::new(),
                    sql: "SELECT 1".into(),
                    params: Vec::new(),
                });
                view.run_or_ask("SELECT 1".into(), Vec::new(), FollowUp::ClosePeek, cx);
                assert!(view.fk_peek.is_some(), "the peek stays while the dialog is open");
                view.confirm_replace_query(window, cx);
            })
        });
        view.read_with(cx, |view, _| {
            assert!(view.fk_peek.is_none(), "the confirmed run closed the peek")
        });
    }

    #[gpui::test]
    fn a_confirmed_favorite_load_keeps_its_status(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        occupied(&view, cx);
        cx.update(|window, cx| view.update(cx, |view, cx| view.load_favorite("SELECT 2", window, cx)));
        cx.update(|window, cx| view.update(cx, |view, cx| view.confirm_replace_query(window, cx)));
        view.read_with(cx, |view, cx| {
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 2");
            assert_eq!(view.status, "Loaded the favorite into the editor");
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
            view.read_with(cx, |view, cx| view.top_surface(cx)),
            Some(crate::ui::keys::Surface::ReplaceQuery)
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.replace_query_confirm.is_none());
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'unsaved'");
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
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 1");
        });
    }
}
