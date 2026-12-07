use bookie_app_services::closed_drafts::ClosedDraft;
use bookie_gpui::shell::Tab;
use gpui::{App, Context, Window};

use crate::GridView;

impl GridView {
    pub(crate) fn announce_recovered_query(&mut self) -> bool {
        let Some((_, database)) = &self.recovered_query_context else {
            return false;
        };
        let warning = match database {
            Some(database) => format!(
                "This query was saved for database {database}. Check the active connection and database before running it"
            ),
            None => "The saved database is unknown. Check the active connection and database before running this query"
                .into(),
        };
        self.status = warning.clone();
        if !self
            .notices
            .items
            .iter()
            .any(|notice| notice.text == warning && !notice.read)
        {
            self.notices.push(warning, crate::notifications::NoticeKind::Warning);
        }
        true
    }

    pub(crate) fn recover_workspace_drafts(&mut self, cx: &mut Context<Self>) {
        let (Some(connection), Some(store)) = (self.saved_connection_id(), self.closed_drafts.clone()) else {
            self.status = "Open a saved connection and enable draft storage first".into();
            return;
        };
        self.status = "Reading saved workspace queries…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let queries = bookie_app_services::workspace_recovery::read_default_saved_sql(connection)?;
                    let imported = queries.len();
                    store.import(queries)?;
                    store.flush()?;
                    Ok::<_, String>(imported)
                })
                .await;
            this.update(cx, |this, cx| {
                this.status = match result {
                    Ok(count) => {
                        format!("Processed {count} saved queries. Use Reopen the last closed tab to open them")
                    }
                    Err(error) => format!("Could not import workspace queries: {error}"),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn remember_query_draft(&mut self, cx: &App) -> bool {
        let context = self.recovered_query_context.clone();
        let draft = ClosedDraft {
            sql: self.sql_input(cx).read(cx).value().to_string(),
            connection: context
                .as_ref()
                .map_or_else(|| self.saved_connection_id(), |(connection, _)| *connection),
            database: context.as_ref().and_then(|(_, database)| database.clone()),
            from_workspace: context.is_some(),
            bookmarks: self.bookmarked_lines(cx),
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
            self.report_failure("save the query draft; keep this window open", &error.to_string());
            return false;
        }
        true
    }

    pub(crate) fn remember_open_query_draft(&mut self, cx: &App) -> bool {
        if !self.sql_input(cx).read(cx).value().trim().is_empty() {
            return self.remember_query_draft(cx);
        }
        true
    }

    pub(crate) fn forget_reopened_draft(&mut self, cx: &App) {
        if let Some(drafts) = &self.closed_drafts {
            if let Some((connection, database)) = &self.recovered_query_context {
                drafts.forget_latest(&ClosedDraft {
                    sql: self.sql_input(cx).read(cx).value().to_string(),
                    connection: *connection,
                    database: database.clone(),
                    from_workspace: true,
                    bookmarks: Vec::new(),
                });
            } else {
                drafts.forget_latest_if(self.sql_input(cx).read(cx).value().as_ref(), self.saved_connection_id());
            }
        }
    }

    pub(crate) fn restore_query_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tabs.items.contains(&Tab::Query)
            && !self.sql_input(cx).read(cx).value().is_empty()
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
                self.report_failure("reopen the query draft", &error.to_string());
                return true;
            }
        };
        let different_connection = draft.connection.is_some() && draft.connection != self.saved_connection_id();
        self.tabs.open_query();
        self.sync_grid_owner(cx);
        self.set_sql_text(draft.sql, window, cx);
        self.restore_bookmarks(&draft.bookmarks, cx);
        self.recovered_query_context = draft.from_workspace.then(|| (draft.connection, draft.database.clone()));
        if !self.announce_recovered_query() {
            self.status = if different_connection {
                "Reopened a query from a different connection. Check the connection before running it".into()
            } else {
                "Reopened the last closed query".into()
            };
        }
        true
    }

    pub(crate) fn go_to_last_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.query_tab.read(cx).last_edit else {
            self.status = "There is no edit to return to".into();
            return;
        };
        if self.tabs.current() != &Tab::Query {
            self.tabs.open_query();
            self.sync_grid_owner(cx);
        }
        self.sql_input(cx)
            .update(cx, |input, cx| input.set_cursor_position(position, window, cx));
    }
}
