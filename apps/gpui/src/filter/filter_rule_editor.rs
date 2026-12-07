use bookie_core::{ColumnInfo, sql_dialect::inline_simple_params};

use crate::filter::filter_rule_ui::filter_set_clause;
use crate::*;

fn column_info(meta: &bookie_gpui::model::ColumnMeta) -> ColumnInfo {
    ColumnInfo {
        name: meta.name.clone(),
        data_type: meta.data_type.clone(),
        nullable: true,
        primary_key: meta.primary_key,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    }
}

fn same_statement(left: &str, right: &str) -> bool {
    let clean = |text: &str| text.trim().trim_end_matches(';').trim_end().to_owned();
    clean(left) == clean(right)
}

pub(crate) fn editor_text_with(current: &str, executed: &str, wrapped: String) -> String {
    if current.trim().is_empty() || same_statement(current, executed) {
        wrapped
    } else {
        format!("{}\n\n{wrapped}", current.trim_end())
    }
}

pub(crate) fn wrapped_query(sql: &str, clause: &str) -> String {
    let inner = sql.trim().trim_end_matches(';').trim_end();
    format!("SELECT * FROM (\n{inner}\n) q\nWHERE {clause}")
}

impl GridView {
    pub(crate) fn can_open_rule_in_editor(&self, cx: &App) -> bool {
        self.grid_is_query && self.live.is_some() && self.grid(cx).source.executed_sql().is_some()
    }

    pub(crate) fn open_rule_in_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(sql)) = (
            self.live.clone(),
            self.grid(cx).source.executed_sql().map(str::to_owned),
        ) else {
            return;
        };
        let text = self.rule_set_from_dialog(cx).and_then(|set| {
            let columns: Vec<ColumnInfo> = self.grid(cx).source.columns().iter().map(column_info).collect();
            let (clause, params) = filter_set_clause(&session.driver_id, &columns, &set)?;
            let clause = inline_simple_params(&session.driver_id, &clause, &params)
                .ok_or_else(|| "These values cannot be written as SQL; use Filter instead".to_string())?;
            Ok(wrapped_query(&sql, &clause))
        });
        match text {
            Ok(text) => {
                self.update_filters(cx, |filters| filters.rule.open = false);
                self.tabs.open_query();
                self.sync_grid_owner(cx);
                let current = self.sql_input(cx).read(cx).value().to_string();
                self.set_sql_text(editor_text_with(&current, &sql, text), window, cx);
                self.focus_editor = true;
                self.status = "Wrote the filtered query into the SQL editor; run it when ready".into();
            }
            Err(message) => self.status = message,
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editor_keeps_other_text_and_replaces_only_the_query_that_made_the_result() {
        let wrapped = || "SELECT * FROM (\nq\n) q\nWHERE x".to_string();
        assert_eq!(editor_text_with("select 1;", "select 1", wrapped()), wrapped());
        assert_eq!(editor_text_with("  ", "select 1", wrapped()), wrapped());
        assert_eq!(
            editor_text_with("select 2;", "select 1", wrapped()),
            format!("select 2;\n\n{}", wrapped())
        );
    }

    #[test]
    fn the_query_is_wrapped_without_its_trailing_semicolon() {
        assert_eq!(
            wrapped_query("select * from orders;\n", "\"id\" > 3"),
            "SELECT * FROM (\nselect * from orders\n) q\nWHERE \"id\" > 3"
        );
    }
}
