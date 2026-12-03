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
                .child(div().flex().flex_wrap().gap_1().children(retry).children(manage)),
        )
    }
}
