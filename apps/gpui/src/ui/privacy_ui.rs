use std::borrow::Cow;

use gpui::{Div, Stateful, div, prelude::*};

use crate::GridView;

impl GridView {
    pub(crate) fn private_activity_result(&self, cx: &gpui::App) -> bool {
        self.privacy_mode
            && matches!(self.tabs.current(), crate::Tab::Query)
            && self
                .runs(cx)
                .slots
                .get(self.runs(cx).active)
                .is_some_and(|slot| slot.activity)
    }

    pub(crate) fn privacy_text<'a>(&self, original: &'a str, masked: &'static str) -> &'a str {
        if self.privacy_mode && !original.is_empty() {
            masked
        } else {
            original
        }
    }

    pub(crate) fn status_for_display<'a>(&self, text: &'a str) -> &'a str {
        let masked = self
            .notices
            .items
            .first()
            .filter(|notice| notice.text == text)
            .map_or("Status details hidden", |notice| notice.kind.private_summary());
        self.privacy_text(text, masked)
    }

    pub(crate) fn statement_preview_for_display(&self, sql: &str) -> String {
        if self.privacy_mode && !sql.is_empty() {
            "Statement hidden".into()
        } else {
            bookie_gpui::messages::one_line_sql(sql, bookie_gpui::messages::MAX_STATEMENT_CHARS)
        }
    }

    pub(crate) fn table_name_for_display(&self, table: &bookie_core::TableInfo) -> String {
        if self.privacy_mode {
            table.name.clone()
        } else {
            bookie_gpui::shell::table_label(table)
        }
    }

    pub(crate) fn tab_title_for_display(&self, tab: &crate::Tab) -> String {
        match tab {
            crate::Tab::Table(table) => self.table_name_for_display(table),
            other => other.title(),
        }
    }

    pub(crate) fn connection_popup_scope(&self, id: &'static str) -> Stateful<Div> {
        div().id((id, usize::from(self.privacy_mode)))
    }

    pub(crate) fn connection_name_for_display<'a>(&self, id: Option<uuid::Uuid>, original: &'a str) -> Cow<'a, str> {
        if !self.privacy_mode {
            return Cow::Borrowed(original);
        }
        let position = id.and_then(|id| self.connections.iter().position(|saved| saved.id == id));
        match position {
            Some(index) => Cow::Owned(format!("Connection {}", index + 1)),
            None => Cow::Borrowed("Connection"),
        }
    }

    pub(crate) fn catalog_connection_for_display(&self) -> Cow<'_, str> {
        let saved = self
            .live
            .as_ref()
            .and_then(|live| live.saved.as_ref())
            .map(|(id, _)| *id);
        self.connection_name_for_display(saved, &self.catalog.connection)
    }

    pub(crate) fn database_for_display<'a>(&self, original: &'a str) -> &'a str {
        if self.privacy_mode { "Database" } else { original }
    }
}
