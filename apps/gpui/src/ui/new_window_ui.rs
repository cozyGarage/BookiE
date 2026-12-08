use std::path::Path;
use std::process::{Command, Stdio};

use crate::*;

const LAUNCH_VARIABLES: [&str; 8] = [
    "BOOKIE_PROTOTYPE_FILE",
    "BOOKIE_PROTOTYPE_CONNECTION",
    "BOOKIE_PROTOTYPE_TABLE",
    "BOOKIE_PROTOTYPE_START",
    "BOOKIE_PROTOTYPE_ROWS",
    "BOOKIE_PROTOTYPE_AUTOSCROLL",
    "BOOKIE_PROTOTYPE_AUTOSCROLL_PACING",
    "BOOKIE_PROTOTYPE_AUTOSCROLL_SCOPE",
];

pub(crate) fn new_window_command(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    for name in LAUNCH_VARIABLES {
        command.env_remove(name);
    }
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

impl GridView {
    pub(crate) fn new_window_actions(&self) -> Vec<Action> {
        vec![Action {
            id: "new-window",
            label: "Open a new window".to_string(),
            enabled: true,
        }]
    }

    pub(crate) fn disconnect_actions(&self) -> Vec<Action> {
        vec![Action {
            id: "disconnect",
            label: "Disconnect".to_string(),
            enabled: self.live.is_some(),
        }]
    }

    pub(crate) fn disconnect(&mut self, cx: &mut Context<Self>) {
        if self.fonts.save.is_some() {
            self.status = "Settings are saving; wait before disconnecting".into();
            cx.notify();
            return;
        }
        if self.transaction_open() {
            self.status = "Commit or roll back the transaction before disconnecting".into();
            cx.notify();
            return;
        }
        if self.live.is_none() {
            self.status = "There is no connection to disconnect".into();
            return;
        }
        if self.save.in_flight() || !self.cell_edit(cx).edits.is_empty() || self.has_view_edits(cx) {
            self.status = "Save or discard the pending edits before disconnecting".into();
            cx.notify();
            return;
        }
        if !self.remember_open_query_draft(cx) {
            cx.notify();
            return;
        }
        match std::env::current_exe().and_then(|executable| new_window_command(&executable).spawn()) {
            Ok(_) => cx.quit(),
            Err(error) => {
                self.report_failure("open a clean window, so the connection stays open", &error.to_string());
                cx.notify();
            }
        }
    }

    pub(crate) fn open_new_window(&mut self, cx: &mut Context<Self>) {
        if self.fonts.save.is_some() {
            self.status = "Settings are saving; wait before opening a new window".into();
            cx.notify();
            return;
        }
        self.status = match std::env::current_exe().and_then(|executable| new_window_command(&executable).spawn()) {
            Ok(_) => "Opened a new window".into(),
            Err(error) => format!("Could not open a new window: {error}"),
        };
        cx.notify();
    }
}

#[cfg(test)]
#[path = "new_window_ui_tests.rs"]
mod tests;
