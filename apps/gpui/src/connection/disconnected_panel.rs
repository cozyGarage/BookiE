use gpui::{Div, div, prelude::*, px, rgb};

use crate::GridView;
use crate::surfaces::{ButtonKind, button};
use bookie_gpui::live::Origin;
use bookie_gpui::theme::{Theme, size};

impl GridView {
    pub(crate) fn disconnected_panel(&self, theme: Theme, cx: &mut gpui::Context<Self>) -> Option<Div> {
        if self.live.is_some() {
            return None;
        }
        let failure = self.sidebar.failed_connect.clone();
        let saved_id = failure.as_ref().and_then(|(origin, _)| match origin {
            Origin::Saved(id) => uuid::Uuid::parse_str(id).ok(),
            Origin::File(_) => None,
        });
        let recovery_profile = saved_id.and_then(|id| {
            self.connections
                .iter()
                .find(|connection| {
                    connection.id == id
                        && drivers_registry::default_registry()
                            .get(&connection.driver_id)
                            .is_some_and(|driver| {
                                driver
                                    .snapshot_recovery_maintenance_database(&connection.location.database)
                                    .is_some()
                            })
                })
                .map(|connection| (id, connection.name.clone()))
        });
        let heading = if failure.is_some() {
            "Could not connect"
        } else {
            "Not connected"
        };
        let detail = match &failure {
            Some(_) if self.privacy_mode => "Details are hidden in privacy mode.".to_string(),
            Some((_, message)) => message.clone(),
            None => "Choose a connection above to open it.".to_string(),
        };
        let retry = failure.map(|(origin, _)| {
            button(ButtonKind::Primary, "sidebar-retry-connection", "Retry", theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.connect(origin.clone(), cx);
                    cx.notify();
                },
            ))
        });
        let manage = saved_id.map(|id| {
            div()
                .flex()
                .gap_1()
                .child(
                    button(ButtonKind::Ghost, "sidebar-edit-connection", "Edit", theme)
                        .on_click(cx.listener(move |this, _, _, cx| this.edit_connection(id, cx))),
                )
                .child(
                    button(ButtonKind::Destructive, "sidebar-delete-connection", "Delete", theme)
                        .on_click(cx.listener(move |this, _, _, cx| this.edit_connection_then(id, true, cx))),
                )
        });
        let recovery = recovery_profile.map(|(id, name)| {
            button(
                ButtonKind::Ghost,
                "review-saved-snapshot-recovery",
                "Review snapshot recovery",
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.review_saved_snapshot_profile(id, name.clone(), cx)))
        });
        Some(
            div()
                .debug_selector(|| "sidebar-disconnected".into())
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .border_b_1()
                .border_color(rgb(theme.border))
                .child(div().child(heading))
                .child(
                    div()
                        .text_size(px(size::TEXT_SMALL))
                        .text_color(rgb(theme.muted_foreground))
                        .child(detail),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(retry)
                        .children(recovery)
                        .children(manage),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use bookie_gpui::live::Origin;
    use gpui::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use crate::ui_tests::open;

    #[gpui::test]
    fn a_failed_connection_explains_itself_and_offers_a_retry(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        cx.update(|window, cx| window.render_frame(cx));
        assert!(cx.debug_bounds("sidebar-disconnected").is_some(), "idle panel");
        assert!(
            cx.debug_bounds("sidebar-retry-connection").is_none(),
            "nothing to retry yet"
        );

        let missing = std::path::PathBuf::from("/nonexistent/bookie-test.sqlite");
        view.update(cx, |view, cx| view.connect(Origin::File(missing.clone()), cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        view.read_with(cx, |view, _| {
            let (origin, message) = view.sidebar.failed_connect.as_ref().expect("the failure is kept");
            assert_eq!(origin, &Origin::File(missing.clone()));
            assert!(!message.is_empty());
        });
        let retry = cx.debug_bounds("sidebar-retry-connection").expect("retry button");
        assert!(
            cx.debug_bounds("sidebar-edit-connection").is_none(),
            "a file has no saved entry to edit"
        );

        view.update(cx, |view, _| view.status.clear());
        cx.simulate_click(retry.center(), Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.sidebar.failed_connect.is_some()));
    }

    #[gpui::test]
    fn a_failed_saved_profile_with_recovery_support_offers_snapshot_recovery(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let id = uuid::Uuid::new_v4();
        view.update(cx, |view, _| {
            view.connections = vec![bookie_app_services::read_session::ConnectionSummary {
                id,
                name: "Production profile".into(),
                driver_id: "postgres".into(),
                location: bookie_app_services::read_session::ConnectionLocation {
                    database: "orders".into(),
                    ..Default::default()
                },
                read_only: false,
                environment: bookie_core::Environment::Prod,
                color: None,
                group: None,
                tags: Vec::new(),
                last_opened_at: None,
            }];
            view.sidebar.failed_connect = Some((Origin::Saved(id.to_string()), "database unavailable".into()));
        });
        cx.update(|window, cx| window.render_frame(cx));

        assert!(cx.debug_bounds("review-saved-snapshot-recovery").is_some());
    }

    #[gpui::test]
    fn a_failed_non_postgres_profile_does_not_offer_snapshot_recovery(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let id = uuid::Uuid::new_v4();
        view.update(cx, |view, _| {
            view.connections = vec![bookie_app_services::read_session::ConnectionSummary {
                id,
                name: "MySQL profile".into(),
                driver_id: "mysql".into(),
                read_only: false,
                environment: bookie_core::Environment::Local,
                color: None,
                group: None,
                tags: Vec::new(),
                location: Default::default(),
                last_opened_at: None,
            }];
            view.sidebar.failed_connect = Some((Origin::Saved(id.to_string()), "database unavailable".into()));
        });
        cx.update(|window, cx| window.render_frame(cx));

        assert!(cx.debug_bounds("review-saved-snapshot-recovery").is_none());
    }

    #[gpui::test]
    fn the_panel_is_gone_once_a_connection_is_open(cx: &mut TestAppContext) {
        let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
        view.update(cx, |view, _| view.sidebar.failed_connect = None);
        cx.update(|window, cx| window.render_frame(cx));
        assert!(cx.debug_bounds("sidebar-disconnected").is_none());
    }
}
