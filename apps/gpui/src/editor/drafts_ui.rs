use bookie_app_services::closed_drafts::ClosedDraft;
use bookie_gpui::shell::Tab;
use gpui::{App, Context, Window};

use crate::GridView;

impl GridView {
    pub(crate) fn remember_query_draft(&mut self, cx: &App) -> bool {
        let draft = ClosedDraft {
            sql: self.sql_input.read(cx).value().to_string(),
            connection: self.saved_connection_id(),
        };
        if draft.sql.trim().is_empty() {
            return true;
        }
        let result = self
            .closed_drafts
            .as_ref()
            .ok_or("Draft storage is unavailable".to_owned())
            .and_then(|drafts| drafts.remember(draft).and_then(|()| drafts.flush()));
        if let Err(error) = result {
            self.status = format!("Could not save the query draft; keep this window open: {error}");
            return false;
        }
        true
    }

    pub(crate) fn remember_open_query_draft(&mut self, cx: &App) -> bool {
        if !self.sql_input.read(cx).value().trim().is_empty() {
            return self.remember_query_draft(cx);
        }
        true
    }

    pub(crate) fn forget_reopened_draft(&mut self, cx: &App) {
        if let Some(drafts) = &self.closed_drafts {
            drafts.forget_latest_if(self.sql_input.read(cx).value().as_ref(), self.saved_connection_id());
        }
    }

    pub(crate) fn restore_query_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tabs.items.contains(&Tab::Query)
            && !self.sql_input.read(cx).value().is_empty()
            && self.closed_drafts.as_ref().is_some_and(|drafts| !drafts.is_empty())
        {
            self.status = "Close the current query before reopening a saved draft".into();
            return true;
        }
        let Some(drafts) = self.closed_drafts.as_ref() else {
            return false;
        };
        let draft = match drafts.take_latest() {
            Ok(Some(draft)) => draft,
            Ok(None) => return false,
            Err(error) => {
                self.status = format!("Could not reopen the query draft: {error}");
                return true;
            }
        };
        let different_connection = draft.connection.is_some() && draft.connection != self.saved_connection_id();
        self.tabs.open_query();
        self.sync_grid_owner();
        self.set_sql_text(draft.sql, window, cx);
        self.status = if different_connection {
            "Reopened a query from a different connection. Check the connection before running it".into()
        } else {
            "Reopened the last closed query".into()
        };
        true
    }

    pub(crate) fn go_to_last_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.last_edit else {
            self.status = "There is no edit to return to".into();
            return;
        };
        if self.tabs.current() != &Tab::Query {
            self.tabs.open_query();
            self.sync_grid_owner();
        }
        self.sql_input
            .update(cx, |input, cx| input.set_cursor_position(position, window, cx));
    }
}
