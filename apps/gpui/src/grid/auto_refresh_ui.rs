use std::time::Duration;

use crate::*;

pub(crate) const AUTO_REFRESH_INTERVAL: Duration = Duration::from_secs(15);

impl GridView {
    pub(crate) fn auto_refresh_due(&self, cx: &App) -> bool {
        self.auto_refresh
            && self.shows_live_table()
            && self.tabs.shows_grid_for(&self.catalog.grid_table)
            && self.cell_edit(cx).edits.is_empty()
            && self.cell_edit(cx).active.is_none()
            && !self.save.busy
            && self.save.pending.is_none()
            && !self.form_open()
            && self.grid(cx).compare.is_none()
    }

    pub(crate) fn toggle_auto_refresh(&mut self, cx: &mut Context<Self>) {
        self.auto_refresh = !self.auto_refresh;
        self.auto_refresh_generation = self.auto_refresh_generation.wrapping_add(1);
        if !self.auto_refresh {
            self.status = "Stopped refreshing the table automatically".into();
            cx.notify();
            return;
        }
        self.status = "Refreshing the table every 15 seconds while nothing is pending".into();
        let generation = self.auto_refresh_generation;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTO_REFRESH_INTERVAL).await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        if !view.auto_refresh || view.auto_refresh_generation != generation {
                            return false;
                        }
                        if view.auto_refresh_due(cx) {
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
                assert!(view.auto_refresh);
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
        view.read_with(cx, |view, _| assert!(!view.auto_refresh));
    }
}
