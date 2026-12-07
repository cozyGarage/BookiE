use std::time::Duration;

use crate::*;

pub(crate) const AUTO_REFRESH_INTERVAL: Duration = Duration::from_secs(15);

impl GridView {
    pub(crate) fn auto_refresh(&self, cx: &App) -> bool {
        !self.grid_is_query && self.shown_table_pane().read(cx).auto_refresh
    }

    pub(crate) fn auto_refresh_due(&self, cx: &App) -> bool {
        self.auto_refresh(cx)
            && self.shows_live_table()
            && self.shows_grid()
            && self.cell_edit(cx).edits.is_empty()
            && self.cell_edit(cx).active.is_none()
            && !self.save.busy
            && self.save.pending.is_none()
            && !self.form_open()
            && self.grid(cx).compare.is_none()
    }

    pub(crate) fn toggle_auto_refresh(&mut self, cx: &mut Context<Self>) {
        if self.grid_is_query || self.table_panes.is_empty() {
            self.status = "Open a table from a connection to refresh it".into();
            cx.notify();
            return;
        }
        let pane = self.shown_table_pane().clone();
        let (enabled, generation) = pane.update(cx, |pane, _| {
            pane.auto_refresh = !pane.auto_refresh;
            pane.auto_refresh_generation = pane.auto_refresh_generation.wrapping_add(1);
            (pane.auto_refresh, pane.auto_refresh_generation)
        });
        if !enabled {
            self.status = "Stopped refreshing the table automatically".into();
            cx.notify();
            return;
        }
        self.status = "Refreshing the table every 15 seconds while nothing is pending".into();
        let pane = pane.downgrade();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTO_REFRESH_INTERVAL).await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        let Some(pane) = pane.upgrade().filter(|pane| view.is_open_table_pane(pane)) else {
                            return false;
                        };
                        let state = pane.read(cx);
                        if !state.auto_refresh || state.auto_refresh_generation != generation {
                            return false;
                        }
                        if view.active_pane() == &pane && view.auto_refresh_due(cx) {
                            view.refresh_table(cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use crate::ui_tests::live_ui_tests::open_live;
    use gpui::TestAppContext;

    #[gpui::test]
    fn auto_refresh_reloads_every_fifteen_seconds_but_not_while_a_form_is_open(cx: &mut TestAppContext) {
        let (view, cx, _orders) = open_live(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                assert!(view.shows_live_table());
                view.status = "marker".into();
                view.toggle_auto_refresh(cx);
                assert!(view.auto_refresh(cx));
                view.status = "marker".into();
            })
        });
        cx.executor().advance_clock(std::time::Duration::from_secs(5));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.status, "marker", "nothing happens before 15 seconds")
        });

        cx.executor().advance_clock(std::time::Duration::from_secs(11));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.status.contains("Refresh"), "{}", view.status)
        });

        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.insert.open = true;
                view.status = "marker".into();
            })
        });
        cx.executor().advance_clock(std::time::Duration::from_secs(16));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.status, "marker", "an open form blocks the refresh")
        });

        cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_auto_refresh(cx)));
        view.read_with(cx, |view, cx| assert!(!view.auto_refresh(cx)));
    }
}
