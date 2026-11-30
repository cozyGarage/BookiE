use crate::*;
use bookie_core::Value;
use std::collections::HashMap;

const MAX_LABEL_ROWS: usize = 256;

/// Bound work to a visible batch rather than reading the entire result set.
pub(crate) fn batch_range(start: u64, total: u64) -> std::ops::Range<u64> {
    start.min(total)..start.saturating_add(MAX_LABEL_ROWS as u64).min(total)
}

pub(crate) fn batch_statement(
    driver: &str,
    table: &bookie_core::TableInfo,
    columns: &[bookie_core::ColumnInfo],
    key: &str,
    label: &str,
    values: &[Value],
) -> Result<(String, Vec<Value>), String> {
    if values.is_empty() || values.len() > MAX_LABEL_ROWS || !columns.iter().any(|c| c.name == label) {
        return Err("Invalid foreign key label batch".into());
    }
    let rules = values
        .iter()
        .map(|value| bookie_core::equality_rule(key, value))
        .collect::<Option<Vec<_>>>()
        .ok_or("Unsupported foreign key value")?;
    let filter = bookie_core::FilterSet {
        combinator: bookie_core::filter::Combinator::Or,
        rules,
        extra_sql: None,
    };
    let (predicate, params) = bookie_core::filter::build_filter_where(driver, columns, &filter)
        .map_err(|error| error.to_string())?
        .ok_or("Empty foreign key label batch")?;
    let key = bookie_core::sql_dialect::quote_ident(driver, key);
    let label = bookie_core::sql_dialect::quote_ident(driver, label);
    let table = bookie_core::sql_dialect::qualified_table(driver, table.schema.as_deref(), &table.name);
    Ok((format!("SELECT {key}, {label} FROM {table} WHERE {predicate}"), params))
}

/// Load one bounded single-column key batch through the normal guarded query path.
pub(crate) fn load_batch(
    session: &std::sync::Arc<bookie_gpui::live::LiveSession>,
    table: &bookie_core::TableInfo,
    key: &str,
    label: &str,
    values: &[Value],
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Vec<(Value, String)>, String> {
    use bookie_gpui::source::ResultSource;
    let columns = session.table_columns(table)?;
    let (sql, params) = batch_statement(&session.driver_id, table, &columns, key, label, values)?;
    let result = session.run_query_bound(&sql, &params, MAX_LABEL_ROWS as u64, cancel)?;
    if result.is_partial() {
        return Err("Foreign key label lookup was truncated".into());
    }
    Ok((0..result.total())
        .filter_map(|row| {
            let cells = result.row(row);
            match (cells.first(), cells.get(1)) {
                (Some(key), Some(label @ Value::Text(_))) => {
                    Some((key.clone(), bookie_gpui::preview::cell_preview(label)))
                }
                _ => None,
            }
        })
        .collect())
}

pub(crate) fn load_labels(
    session: &std::sync::Arc<bookie_gpui::live::LiveSession>,
    table: &bookie_core::TableInfo,
    source: bookie_gpui::source::Source,
    indices: Vec<u64>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<ForeignKeyLabels, String> {
    let mut labels = ForeignKeyLabels::for_source(source.clone());
    let structure = session.table_structure(table)?;
    for fk in &structure.foreign_keys {
        if cancel.is_cancelled() {
            return Err("Canceled foreign key labels".into());
        }
        if fk.columns.len() != 1 || fk.ref_columns.len() != 1 {
            continue;
        }
        if structure
            .foreign_keys
            .iter()
            .filter(|other| other.columns.contains(&fk.columns[0]))
            .count()
            != 1
        {
            continue;
        }
        let Some(column) = source.columns().iter().position(|column| column.name == fk.columns[0]) else {
            continue;
        };
        let target = bookie_core::TableInfo {
            schema: fk.ref_schema.clone().or_else(|| table.schema.clone()),
            name: fk.ref_table.clone(),
        };
        let columns = session.table_columns(&target)?;
        let Some(label) = columns
            .iter()
            .find(|column| column.name == "name" && column.name != fk.ref_columns[0])
        else {
            continue;
        };
        let rows: Vec<_> = indices
            .iter()
            .copied()
            .take(MAX_LABEL_ROWS)
            .filter_map(|index| {
                source
                    .row_ref(index)
                    .and_then(|row| row.get(column))
                    .cloned()
                    .or_else(|| source.row(index).get(column).cloned())
                    .filter(|value| !matches!(value, Value::Null))
                    .map(|value| (index, value))
            })
            .collect();
        let values: Vec<_> = rows.iter().map(|(_, value)| value.clone()).collect();
        if values.is_empty() {
            continue;
        }
        let matches = load_batch(session, &target, &fk.ref_columns[0], &label.name, &values, cancel)?;
        for (index, value) in rows {
            let mut matching = matches.iter().filter(|(key, _)| *key == value);
            if let (Some((_, label)), None) = (matching.next(), matching.next()) {
                labels.insert(index, column, value, label.clone());
            }
        }
    }
    Ok(labels)
}

impl GridView {
    pub(crate) fn start_fk_labels(&mut self, cx: &mut Context<Self>) {
        let (start, end) = self.pager.window();
        self.start_fk_labels_for(batch_range(start, end).collect(), cx);
    }

    pub(crate) fn start_fk_labels_for(&mut self, indices: Vec<u64>, cx: &mut Context<Self>) {
        if self
            .fk_label_request
            .as_ref()
            .is_some_and(|(source, previous)| std::sync::Arc::ptr_eq(source, &self.source) && *previous == indices)
            && self.fonts.settings.foreign_key_labels
            && !self.grid_is_query
        {
            return;
        }
        self.fk_label_work.invalidate();
        if !self.fonts.settings.foreign_key_labels || self.grid_is_query {
            self.fk_label_request = None;
            return;
        }
        let Some(session) = self.live.clone() else { return };
        self.fk_label_work.cancel = tokio_util::sync::CancellationToken::new();
        self.fk_label_request = Some((self.source.clone(), indices.clone()));
        let generation = self.fk_label_work.generation;
        let cancel = self.fk_label_work.cancel.clone();
        let table = self.catalog.grid_table.clone();
        let source = self.source.clone();
        cx.spawn(async move |this, cx| {
            let query_session = session.clone();
            let query_table = table.clone();
            let query_source = source.clone();
            let result = cx
                .background_executor()
                .spawn(async move { load_labels(&query_session, &query_table, query_source, indices, &cancel) })
                .await;
            this.update(cx, |this, cx| {
                if !this.fk_label_work.is_current(generation)
                    || !this.is_current_session(&session)
                    || this.grid_is_query
                    || this.catalog.grid_table != table
                    || !std::sync::Arc::ptr_eq(&this.source, &source)
                    || !this.fonts.settings.foreign_key_labels
                {
                    return;
                }
                if let Ok(labels) = result {
                    this.table.update(cx, |table, cx| {
                        table.delegate_mut().fk_labels = labels;
                        table.refresh(cx);
                    });
                    cx.notify();
                } else {
                    this.fk_label_request = None;
                }
            })
            .ok();
        })
        .detach();
    }
}

/// Display-only data, indexed by the original result row and column.
#[derive(Clone, Default)]
pub(crate) struct ForeignKeyLabels {
    cells: HashMap<(u64, usize), (Value, String)>,
    source: Option<bookie_gpui::source::Source>,
}

impl ForeignKeyLabels {
    pub(crate) fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }
    pub(crate) fn for_source(source: bookie_gpui::source::Source) -> Self {
        Self {
            cells: HashMap::new(),
            source: Some(source),
        }
    }

    pub(crate) fn matches_source(&self, source: &bookie_gpui::source::Source) -> bool {
        self.source
            .as_ref()
            .is_some_and(|cached| std::sync::Arc::ptr_eq(cached, source))
    }

    pub(crate) fn insert(&mut self, row: u64, column: usize, value: Value, label: String) {
        self.cells.insert((row, column), (value, label));
    }

    pub(crate) fn get(&self, row: u64, column: usize, current: &Value) -> Option<&str> {
        self.cells
            .get(&(row, column))
            .and_then(|(value, label)| (value == current).then_some(label.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_cannot_display_the_previous_values_label() {
        let mut labels = ForeignKeyLabels::default();
        labels.insert(7, 2, Value::Int(42), "Ada".into());
        assert_eq!(labels.get(7, 2, &Value::Int(42)), Some("Ada"));
        assert_eq!(labels.get(7, 2, &Value::Int(43)), None);
        assert_eq!(labels.get(8, 2, &Value::Int(42)), None);
        assert_eq!(labels.get(7, 2, &Value::Text("42".into())), None);
    }

    #[test]
    fn batches_are_bounded_and_do_not_overflow() {
        assert_eq!(batch_range(0, 1_000), 0..256);
        assert_eq!(batch_range(999, 1_000), 999..1_000);
        assert_eq!(batch_range(u64::MAX, u64::MAX), u64::MAX..u64::MAX);
    }

    #[test]
    fn batch_binds_values_and_quotes_identifiers() {
        let column = |name: &str| bookie_core::ColumnInfo {
            name: name.into(),
            data_type: "text".into(),
            nullable: false,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            enum_type: None,
            domain_type: None,
        };
        let table = bookie_core::TableInfo {
            schema: Some("public".into()),
            name: "people".into(),
        };
        let secret = "value'); DROP TABLE people; --";
        let (sql, params) = batch_statement(
            "postgres",
            &table,
            &[column("id"), column("name")],
            "id",
            "name",
            &[Value::Text(secret.into())],
        )
        .unwrap();
        assert!(!sql.contains(secret));
        assert!(sql.contains("\"id\""));
        assert_eq!(params, [Value::Text(secret.into())]);
    }
}
