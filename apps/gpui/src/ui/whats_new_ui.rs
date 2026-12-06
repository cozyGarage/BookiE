use bookie_app_services::update_check::RUNNING_VERSION;
use bookie_app_services::whats_new::{WhatsNewDecision, decide, last_launched, notes_for, remember_launched};

use crate::surfaces::{ButtonKind, ConfirmDialog, button, confirm_dialog};
use crate::*;

const CHANGELOG: &str = include_str!("../../../../CHANGELOG.md");

pub(crate) struct WhatsNew {
    version: String,
    notes: String,
}

fn launch_file() -> Option<std::path::PathBuf> {
    bookie_app_services::gpui_config_path("launch.json").ok()
}

fn notes_or_fallback(version: &str) -> String {
    notes_for(CHANGELOG, version).map_or_else(|| format!("BookiE {version}"), |notes| plain_headings(&notes))
}

fn plain_headings(notes: &str) -> String {
    notes
        .lines()
        .map(|line| {
            if line.starts_with('#') {
                line.trim_start_matches('#').trim_start().to_owned()
            } else if let Some(item) = line.strip_prefix("- ") {
                format!("• {item}")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl GridView {
    pub(crate) fn announce_whats_new(&mut self, cx: &mut Context<Self>) {
        let Some(path) = launch_file() else {
            return;
        };
        match decide(last_launched(&path).as_deref(), RUNNING_VERSION) {
            WhatsNewDecision::Show => self.open_whats_new(cx),
            WhatsNewDecision::RememberQuietly => {
                let _ = remember_launched(&path, RUNNING_VERSION);
            }
            WhatsNewDecision::LeaveAlone => {}
        }
    }

    pub(crate) fn open_whats_new(&mut self, cx: &mut Context<Self>) {
        self.whats_new = Some(WhatsNew {
            version: RUNNING_VERSION.to_owned(),
            notes: notes_or_fallback(RUNNING_VERSION),
        });
        cx.notify();
    }

    pub(crate) fn close_whats_new(&mut self, cx: &mut Context<Self>) {
        if let Some(shown) = self.whats_new.take()
            && let Some(path) = launch_file()
            && let Err(error) = remember_launched(&path, &shown.version)
        {
            self.report_failure("remember that you saw what is new", &error.to_string());
        }
        cx.notify();
    }

    pub(crate) fn whats_new_overlay(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let shown = self.whats_new.as_ref()?;
        let dialog = ConfirmDialog {
            id: "whats-new",
            title: format!("What's new in BookiE {}", shown.version).into(),
            body: shown.notes.clone().into(),
            sql: None,
        };
        let actions = vec![
            button(ButtonKind::Primary, "close-whats-new", "Close", theme)
                .debug_selector(|| "close-whats-new".into())
                .on_click(cx.listener(|this, _, _, cx| this.close_whats_new(cx))),
        ];
        Some(confirm_dialog(dialog, actions, theme))
    }
}

#[cfg(test)]
#[path = "whats_new_ui_tests.rs"]
mod tests;
