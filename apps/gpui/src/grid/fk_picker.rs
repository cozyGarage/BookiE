use std::sync::{Arc, Weak};

use bookie_core::{ColumnInfo, ForeignKeyInfo, TableInfo, Value};
use bookie_gpui::source::ResultSource;

use crate::palette_state::PaletteMode;
use crate::picker::{Pick, PickerItem};
use crate::*;

pub(crate) const FK_PICKER_LIMIT: u64 = 1_000;

pub(crate) struct FkChoices {
    target: FkTarget,
    pub values: Vec<(Value, String)>,
    pub truncated: bool,
}

#[derive(Clone)]
struct FkTarget {
    source: Weak<dyn ResultSource>,
    tab: bookie_gpui::shell::Tab,
    generation: u64,
    row: u64,
    column: usize,
}

impl FkTarget {
    fn is_current(&self, view: &GridView, cx: &App) -> bool {
        self.tab == *view.tabs.current()
            && self.generation == view.save.generation
            && self
                .source
                .upgrade()
                .is_some_and(|source| Arc::ptr_eq(&source, &view.grid(cx).source))
            && view.grid(cx).source.editable()
            && view.grid(cx).compare.is_none()
            && !view.form_open()
            && view.cell_edit(cx).active.is_none()
            && self.row < view.grid(cx).source.total()
            && self.column < view.grid(cx).source.columns().len()
            && view.grid(cx).source.update_column_not_denied(self.column)
    }
}

pub(crate) fn single_column_reference<'a>(
    foreign_keys: &'a [ForeignKeyInfo],
    column: &str,
) -> Option<&'a ForeignKeyInfo> {
    let mut matching = foreign_keys
        .iter()
        .filter(|fk| fk.columns.iter().any(|name| name == column));
    let fk = matching.next()?;
    (matching.next().is_none() && fk.columns.len() == 1 && fk.ref_columns.len() == 1).then_some(fk)
}

pub(crate) fn lookup_statement(driver: &str, table: &TableInfo, key: &str, label: Option<&str>) -> String {
    let quote = |name: &str| bookie_core::sql_dialect::quote_ident(driver, name);
    let selected = label.map_or_else(|| quote(key), |label| format!("{}, {}", quote(key), quote(label)));
    let order = format!("{} ASC", quote(key));
    format!(
        "SELECT {selected} FROM {}{}",
        bookie_core::sql_dialect::qualified_table(driver, table.schema.as_deref(), &table.name),
        bookie_core::sql_dialect::build_order_and_pagination(driver, Some(&order), FK_PICKER_LIMIT + 1, 0)
    )
}

fn label_column<'a>(columns: &'a [ColumnInfo], key: &str) -> Option<&'a ColumnInfo> {
    ["name", "label", "title", "display_name", "username"]
        .into_iter()
        .find_map(|name| {
            let mut matching = columns
                .iter()
                .filter(|column| column.name.eq_ignore_ascii_case(name) && !column.name.eq_ignore_ascii_case(key));
            let column = matching.next()?;
            matching.next().is_none().then_some(column)
        })
}

fn load_choices(
    session: &Arc<bookie_gpui::live::LiveSession>,
    table: &TableInfo,
    column: &str,
    cancel: &CancellationToken,
) -> Result<(Vec<(Value, String)>, bool), String> {
    let structure = session.table_structure_controlled(table, cancel)?;
    let fk = single_column_reference(&structure.foreign_keys, column)
        .ok_or("This column is not a single-column foreign key")?;
    let target = TableInfo {
        schema: fk.ref_schema.clone().or_else(|| table.schema.clone()),
        name: fk.ref_table.clone(),
    };
    let key = &fk.ref_columns[0];
    let columns = session.table_columns_controlled(&target, cancel)?;
    let label = label_column(&columns, key).map(|column| column.name.as_str());
    let sql = lookup_statement(&session.driver_id, &target, key, label);
    let result = session.run_side_query_bound(&sql, &[], FK_PICKER_LIMIT + 1, cancel)?;
    let truncated = result.total() > FK_PICKER_LIMIT || result.is_partial();
    let values = (0..result.total().min(FK_PICKER_LIMIT))
        .filter_map(|index| {
            let row = result.row(index);
            let value = row.first().cloned().filter(|value| !matches!(value, Value::Null))?;
            let shown = bookie_gpui::preview::cell_preview(&value);
            let title = match row.get(1) {
                Some(Value::Null) | None => shown,
                Some(label) => format!("{shown} — {}", bookie_gpui::preview::cell_preview(label)),
            };
            Some((value, title))
        })
        .collect();
    Ok((values, truncated))
}

impl GridView {
    pub(crate) fn begin_fk_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = self.live.clone().filter(|_| self.fk_nav_enabled(cx)) else {
            return;
        };
        let Some(cursor) = self.grid(cx).cell_cursor else {
            return;
        };
        if !self.grid(cx).source.editable() || !self.grid(cx).source.update_column_not_denied(cursor.column) {
            self.status = "This result cannot be edited".into();
            cx.notify();
            return;
        }
        let Some((_, column_name)) = self.active_row_with_names(cx) else {
            return;
        };
        let target = FkTarget {
            source: Arc::downgrade(&self.grid(cx).source),
            tab: self.tabs.current().clone(),
            generation: self.save.generation,
            row: self.source_row(self.base(cx) + cursor.row as u64, cx),
            column: cursor.column,
        };
        let (generation, cancel) = self.begin_fk_lookup();
        let table = self.catalog.grid_table.clone();
        let current_session = live.clone();
        let current_table = table.clone();
        self.status = "Loading referenced values…".into();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { load_choices(&live, &table, &column_name, &cancel) })
                .await;
            this.update_in(cx, |this, window, cx| {
                if !this.fk_lookup_is_current(generation, &current_session, &current_table)
                    || !target.is_current(this, cx)
                {
                    return;
                }
                match loaded {
                    Ok((values, truncated)) => {
                        this.status = if truncated {
                            format!("Showing the first {FK_PICKER_LIMIT} referenced values")
                        } else {
                            bookie_gpui::messages::plural(values.len(), "referenced value", "referenced values")
                        };
                        this.fk_choices = Some(FkChoices {
                            target,
                            values,
                            truncated,
                        });
                        this.open_picker(PaletteMode::ForeignKeyValue, window, cx);
                    }
                    Err(message) => this.status = message,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn fk_value_items(&self, needle: &str) -> Vec<PickerItem> {
        let Some(choices) = self.fk_choices.as_ref() else {
            return Vec::new();
        };
        let needle = needle.trim().to_lowercase();
        let subtitle = if choices.truncated {
            format!("One of the first {FK_PICKER_LIMIT} values, in key order")
        } else {
            "Staged like any edit; review and save to apply".to_owned()
        };
        choices
            .values
            .iter()
            .enumerate()
            .filter(|(_, (_, title))| needle.is_empty() || title.to_lowercase().contains(&needle))
            .map(|(index, (_, title))| PickerItem {
                title: title.clone(),
                subtitle: subtitle.clone(),
                pick: Pick::ForeignKeyValue(index),
            })
            .collect()
    }

    pub(crate) fn pick_fk_value(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(choices) = self.fk_choices.take() else {
            return;
        };
        if !choices.target.is_current(self, cx) {
            self.status = "The result changed; choose the value again".into();
            cx.notify();
            return;
        }
        let Some((value, _)) = choices.values.get(index) else {
            return;
        };
        self.stage_choice(choices.target.row, choices.target.column, value.clone(), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fk(columns: &[&str], table: &str) -> ForeignKeyInfo {
        ForeignKeyInfo {
            name: format!("{table}_fk"),
            columns: columns.iter().map(|name| (*name).to_owned()).collect(),
            ref_schema: None,
            ref_table: table.into(),
            ref_columns: columns.iter().map(|_| "id".to_owned()).collect(),
            on_delete: None,
            on_update: None,
        }
    }

    #[test]
    fn only_an_unambiguous_single_column_reference_is_offered() {
        let keys = [fk(&["customer_id"], "customers"), fk(&["a", "b"], "pairs")];
        assert_eq!(
            single_column_reference(&keys, "customer_id").map(|fk| fk.ref_table.as_str()),
            Some("customers")
        );
        assert!(
            single_column_reference(&keys, "a").is_none(),
            "composite keys are not offered"
        );
        assert!(single_column_reference(&keys, "total").is_none());
        let twice = [fk(&["owner_id"], "users"), fk(&["owner_id"], "teams")];
        assert!(
            single_column_reference(&twice, "owner_id").is_none(),
            "an ambiguous column is not offered"
        );
    }

    #[test]
    fn the_lookup_is_bounded_ordered_and_quoted_for_each_dialect() {
        let table = TableInfo {
            schema: Some("app".into()),
            name: "cus\"tomers".into(),
        };
        assert_eq!(
            lookup_statement("postgres", &table, "id", Some("name")),
            "SELECT \"id\", \"name\" FROM \"app\".\"cus\"\"tomers\" ORDER BY \"id\" ASC LIMIT 1001 OFFSET 0"
        );
        assert_eq!(
            lookup_statement("mssql", &table, "id", None),
            "SELECT [id] FROM [app].[cus\"tomers] ORDER BY [id] ASC OFFSET 0 ROWS FETCH NEXT 1001 ROWS ONLY"
        );
        assert!(lookup_statement("oracle", &table, "id", None).ends_with("FETCH NEXT 1001 ROWS ONLY"));
    }
}
