use crate::*;
use bookie_core::Value;
use std::collections::HashMap;

const MAX_LABEL_ROWS: usize = 256;
const MAX_LABEL_BIND_PARAMS: usize = 900;
const LABEL_PREFETCH_STRIDE: u64 = (MAX_LABEL_ROWS / 2) as u64;

pub(crate) fn batch_range(start: u64, total: u64) -> std::ops::Range<u64> {
    start.min(total)..start.saturating_add(MAX_LABEL_ROWS as u64).min(total)
}

fn requested_indices(mut indices: Vec<u64>, total: u64) -> Vec<u64> {
    indices.retain(|index| *index < total);
    indices.sort_unstable();
    indices.dedup();
    indices.truncate(MAX_LABEL_ROWS);
    let (Some(first), Some(last)) = (indices.first().copied(), indices.last().copied()) else {
        return Vec::new();
    };
    let window_start = first / LABEL_PREFETCH_STRIDE * LABEL_PREFETCH_STRIDE;
    let window_end = window_start.saturating_add(MAX_LABEL_ROWS as u64).min(total);
    if last < window_end {
        return (window_start..window_end).collect();
    }
    indices
}

fn batch_capacity(key_count: usize) -> Option<usize> {
    if key_count == 0 || key_count > MAX_LABEL_BIND_PARAMS {
        return None;
    }
    Some(MAX_LABEL_BIND_PARAMS / key_count)
}

pub(crate) fn batch_statement(
    driver: &str,
    table: &bookie_core::TableInfo,
    columns: &[bookie_core::ColumnInfo],
    keys: &[String],
    label: &str,
    values: &[Vec<Value>],
) -> Result<(String, Vec<Value>), String> {
    if keys.is_empty()
        || values.is_empty()
        || values.len() > MAX_LABEL_ROWS
        || keys
            .iter()
            .any(|key| columns.iter().filter(|column| column.name == *key).count() != 1)
        || keys.iter().any(|key| key == label)
        || columns.iter().filter(|column| column.name == label).count() != 1
        || keys.iter().collect::<std::collections::HashSet<_>>().len() != keys.len()
        || values.iter().any(|row| row.len() != keys.len())
        || values.iter().flatten().any(|value| matches!(value, Value::Null))
        || values.len().saturating_mul(keys.len()) > MAX_LABEL_BIND_PARAMS
    {
        return Err("Invalid foreign key label batch".into());
    }
    let mut clauses = Vec::with_capacity(values.len());
    let mut params = Vec::with_capacity(values.len() * keys.len());
    for row in values {
        let rules = keys
            .iter()
            .zip(row)
            .map(|(key, value)| bookie_core::equality_rule(key, value))
            .collect::<Option<Vec<_>>>()
            .ok_or("Unsupported foreign key value")?;
        let filter = bookie_core::FilterSet {
            combinator: bookie_core::filter::Combinator::And,
            rules,
            extra_sql: None,
        };
        let (predicate, row_params) =
            bookie_core::filter::build_filter_where_with_offset(driver, columns, &filter, params.len())
                .map_err(|error| error.to_string())?
                .ok_or("Empty foreign key label batch")?;
        clauses.push(format!("({predicate})"));
        params.extend(row_params);
    }
    let selected = keys
        .iter()
        .map(|key| bookie_core::sql_dialect::quote_ident(driver, key))
        .chain(std::iter::once(bookie_core::sql_dialect::quote_ident(driver, label)))
        .collect::<Vec<_>>()
        .join(", ");
    let table = bookie_core::sql_dialect::qualified_table(driver, table.schema.as_deref(), &table.name);
    let predicate = clauses.join(" OR ");
    Ok((format!("SELECT {selected} FROM {table} WHERE {predicate}"), params))
}

pub(crate) fn load_batch(
    session: &std::sync::Arc<bookie_gpui::live::LiveSession>,
    table: &bookie_core::TableInfo,
    columns: &[bookie_core::ColumnInfo],
    keys: &[String],
    label: &str,
    values: &[Vec<Value>],
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Vec<(Vec<Value>, String)>, String> {
    use bookie_gpui::source::ResultSource;
    let (sql, params) = batch_statement(&session.driver_id, table, columns, keys, label, values)?;
    let row_limit = u64::try_from(values.len()).map_err(|_| "Foreign key label batch is too large")?;
    let result = session.run_side_query_bound(&sql, &params, row_limit, cancel)?;
    if result.is_partial() {
        return Err("Foreign key label lookup was truncated".into());
    }
    let rows = (0..result.total())
        .filter_map(|row| {
            let cells = result.row(row);
            let Some(Value::Text(label)) = cells.get(keys.len()) else {
                return None;
            };
            let key = cells.iter().take(keys.len()).cloned().collect::<Vec<_>>();
            Some((key, bookie_gpui::preview::cell_preview(&Value::Text(label.clone()))))
        })
        .collect::<Vec<_>>();
    Ok(unique_labels(rows))
}

fn unique_labels(rows: impl IntoIterator<Item = (Vec<Value>, String)>) -> Vec<(Vec<Value>, String)> {
    let mut matches: Vec<(Vec<Value>, Option<String>)> = Vec::new();
    for (key, label) in rows {
        if let Some((_, previous)) = matches.iter_mut().find(|(matched, _)| *matched == key) {
            *previous = None;
        } else {
            matches.push((key, Some(label)));
        }
    }
    matches
        .into_iter()
        .filter_map(|(key, label)| label.map(|label| (key, label)))
        .collect()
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
        if !unambiguous_fk(&structure.foreign_keys, fk)
            || fk.columns.is_empty()
            || fk.columns.len() != fk.ref_columns.len()
            || batch_capacity(fk.ref_columns.len()).is_none()
        {
            continue;
        }
        let Some(source_columns) = source_column_indices(source.columns(), &fk.columns) else {
            continue;
        };
        let target = bookie_core::TableInfo {
            schema: fk.ref_schema.clone().or_else(|| table.schema.clone()),
            name: fk.ref_table.clone(),
        };
        let Ok(columns) = session.table_columns(&target) else {
            continue;
        };
        let Some(label) = display_column(&columns, &fk.ref_columns) else {
            continue;
        };
        let rows = indices
            .iter()
            .copied()
            .take(MAX_LABEL_ROWS)
            .filter_map(|index| source_key_values(&source, index, &source_columns).map(|values| (index, values)))
            .collect::<Vec<_>>();
        let Some(batch_len) = batch_capacity(fk.ref_columns.len()) else {
            continue;
        };
        for batch in rows.chunks(batch_len) {
            if cancel.is_cancelled() {
                return Err("Canceled foreign key labels".into());
            }
            let values = batch.iter().map(|(_, values)| values.clone()).collect::<Vec<_>>();
            let Ok(matches) = load_batch(
                session,
                &target,
                &columns,
                &fk.ref_columns,
                &label.name,
                &values,
                cancel,
            ) else {
                labels.incomplete = true;
                continue;
            };
            for (index, key) in batch {
                if let Some((_, label)) = matches.iter().find(|(matched, _)| matched == key) {
                    labels.insert(*index, source_columns[0], &source_columns, key, label.clone());
                }
            }
        }
    }
    Ok(labels)
}

fn unambiguous_fk(foreign_keys: &[bookie_core::ForeignKeyInfo], fk: &bookie_core::ForeignKeyInfo) -> bool {
    foreign_keys
        .iter()
        .filter(|other| other.columns.iter().any(|column| fk.columns.contains(column)))
        .count()
        == 1
}

fn source_column_indices(columns: &[bookie_gpui::model::ColumnMeta], names: &[String]) -> Option<Vec<usize>> {
    names
        .iter()
        .map(|name| {
            if names.iter().filter(|candidate| *candidate == name).count() != 1 {
                return None;
            }
            let mut matches = columns.iter().enumerate().filter(|(_, column)| column.name == *name);
            let (index, _) = matches.next()?;
            matches.next().is_none().then_some(index)
        })
        .collect()
}

fn source_key_values(source: &bookie_gpui::source::Source, row: u64, columns: &[usize]) -> Option<Vec<Value>> {
    let owned;
    let cells = match source.row_ref(row) {
        Some(cells) => cells,
        None => {
            owned = source.row(row);
            &owned
        }
    };
    columns
        .iter()
        .map(|column| {
            cells
                .get(*column)
                .cloned()
                .filter(|value| !matches!(value, Value::Null))
        })
        .collect()
}

fn display_column<'a>(columns: &'a [bookie_core::ColumnInfo], keys: &[String]) -> Option<&'a bookie_core::ColumnInfo> {
    ["name", "label", "title", "display_name", "username"]
        .into_iter()
        .find_map(|name| {
            let mut matching = columns.iter().filter(|column| {
                column.name.eq_ignore_ascii_case(name) && !keys.iter().any(|key| key.eq_ignore_ascii_case(&column.name))
            });
            let column = matching.next()?;
            matching.next().is_none().then_some(column)
        })
}

impl GridView {
    pub(crate) fn start_fk_labels(&mut self, cx: &mut Context<Self>) {
        let (start, end) = self.pager.window();
        self.start_fk_labels_for(batch_range(start, end).collect(), cx);
    }

    pub(crate) fn start_fk_labels_for(&mut self, indices: Vec<u64>, cx: &mut Context<Self>) {
        let indices = requested_indices(indices, self.source.total());
        if indices.is_empty()
            || self
                .fk_label_requests
                .failed
                .as_ref()
                .is_some_and(|failed| std::sync::Arc::ptr_eq(failed, &self.source))
        {
            return;
        }
        if self
            .fk_label_requests
            .request
            .as_ref()
            .is_some_and(|(source, previous)| {
                std::sync::Arc::ptr_eq(source, &self.source) && indices.iter().all(|index| previous.contains(index))
            })
            && self.fonts.settings.foreign_key_labels
            && !self.grid_is_query
        {
            return;
        }
        self.fk_label_work.invalidate();
        if !self.fonts.settings.foreign_key_labels || self.grid_is_query {
            self.fk_label_requests.request = None;
            return;
        }
        let Some(session) = self.live.clone() else { return };
        self.fk_label_work.cancel = tokio_util::sync::CancellationToken::new();
        self.fk_label_requests.request = Some((self.source.clone(), indices.clone()));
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
                    if labels.incomplete {
                        this.fk_label_requests.request = None;
                    }
                    this.table.update(cx, |table, cx| {
                        let delegate = table.delegate_mut();
                        if delegate.fk_labels.matches_source(&source) {
                            delegate.fk_labels.merge(labels);
                        } else {
                            delegate.fk_labels = labels;
                        }
                        table.refresh(cx);
                    });
                    cx.notify();
                } else {
                    this.fk_label_requests.request = None;
                    this.fk_label_requests.failed = Some(source);
                }
            })
            .ok();
        })
        .detach();
    }
}

#[derive(Default)]
pub(crate) struct LabelRequests {
    pub(crate) request: Option<(bookie_gpui::source::Source, Vec<u64>)>,
    pub(crate) failed: Option<bookie_gpui::source::Source>,
}

#[derive(Clone, Default)]
pub(crate) struct ForeignKeyLabels {
    cells: HashMap<(u64, usize), CachedLabel>,
    source: Option<bookie_gpui::source::Source>,
    pub(crate) incomplete: bool,
}

#[derive(Clone)]
struct CachedLabel {
    keys: Vec<(usize, Value)>,
    label: String,
}

impl ForeignKeyLabels {
    pub(crate) fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }
    pub(crate) fn for_source(source: bookie_gpui::source::Source) -> Self {
        Self {
            cells: HashMap::new(),
            source: Some(source),
            incomplete: false,
        }
    }

    pub(crate) fn matches_source(&self, source: &bookie_gpui::source::Source) -> bool {
        self.source
            .as_ref()
            .is_some_and(|cached| std::sync::Arc::ptr_eq(cached, source))
    }

    pub(crate) fn insert(
        &mut self,
        row: u64,
        column: usize,
        key_columns: &[usize],
        key_values: &[Value],
        label: String,
    ) {
        if key_columns.len() != key_values.len() {
            return;
        }
        let keys = key_columns.iter().copied().zip(key_values.iter().cloned()).collect();
        self.cells.insert((row, column), CachedLabel { keys, label });
    }

    pub(crate) fn merge(&mut self, labels: Self) {
        if self.source.as_ref().is_some_and(|source| labels.matches_source(source)) {
            self.cells = labels.cells;
        }
    }

    pub(crate) fn get(
        &self,
        row: u64,
        column: usize,
        current: &Value,
        mut other_key_value: impl FnMut(usize) -> Option<Value>,
    ) -> Option<&str> {
        let cached = self.cells.get(&(row, column))?;
        cached
            .keys
            .iter()
            .all(|(key_column, expected)| {
                let actual = if *key_column == column {
                    Some(current.clone())
                } else {
                    other_key_value(*key_column)
                };
                actual.as_ref() == Some(expected)
            })
            .then_some(cached.label.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_cannot_display_the_previous_values_label() {
        let mut labels = ForeignKeyLabels::default();
        labels.insert(7, 2, &[2], &[Value::Int(42)], "Ada".into());
        assert_eq!(labels.get(7, 2, &Value::Int(42), |_| None), Some("Ada"));
        assert_eq!(labels.get(7, 2, &Value::Int(43), |_| None), None);
        assert_eq!(labels.get(8, 2, &Value::Int(42), |_| None), None);
        assert_eq!(labels.get(7, 2, &Value::Text("42".into()), |_| None), None);
    }

    #[test]
    fn loading_another_window_releases_previous_labels() {
        let source: bookie_gpui::source::Source = std::sync::Arc::new(bookie_gpui::source::Synthetic::new(1_000));
        let mut labels = ForeignKeyLabels::for_source(source.clone());
        labels.insert(0, 0, &[0], &[Value::Int(1)], "first".into());
        let mut next = ForeignKeyLabels::for_source(source);
        next.insert(256, 0, &[0], &[Value::Int(2)], "second".into());
        labels.merge(next);
        assert_eq!(labels.get(0, 0, &Value::Int(1), |_| None), None);
        assert_eq!(labels.get(256, 0, &Value::Int(2), |_| None), Some("second"));
    }

    #[test]
    fn composite_label_is_hidden_when_any_key_component_changes() {
        let mut labels = ForeignKeyLabels::default();
        labels.insert(7, 2, &[2, 3], &[Value::Int(42), Value::Int(9)], "Ada".into());
        assert_eq!(labels.get(7, 2, &Value::Int(42), |_| Some(Value::Int(9))), Some("Ada"));
        assert_eq!(labels.get(7, 2, &Value::Int(42), |_| Some(Value::Int(10))), None);
    }

    #[test]
    fn batches_are_bounded_and_do_not_overflow() {
        assert_eq!(batch_range(0, 1_000), 0..256);
        assert_eq!(batch_range(999, 1_000), 999..1_000);
        assert_eq!(batch_range(u64::MAX, u64::MAX), u64::MAX..u64::MAX);
    }

    #[test]
    fn visible_rows_reuse_a_bounded_prefetch_window() {
        assert_eq!(
            requested_indices(vec![130, 131, 132], 1_000),
            (128..384).collect::<Vec<_>>()
        );
        assert_eq!(
            requested_indices(vec![250, 251, 260], 1_000),
            (128..384).collect::<Vec<_>>()
        );
        assert_eq!(requested_indices(vec![380, 900], 1_000), [380, 900]);
        assert_eq!(requested_indices(vec![130, 131], 200), (128..200).collect::<Vec<_>>());
        assert!(requested_indices(vec![500], 1_000).len() <= MAX_LABEL_ROWS);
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
            &["id".into()],
            "name",
            &[vec![Value::Text(secret.into())]],
        )
        .unwrap();
        assert!(!sql.contains(secret));
        assert!(sql.contains("\"id\""));
        assert_eq!(params, [Value::Text(secret.into())]);
    }

    #[test]
    fn composite_batches_keep_each_key_tuple_together_and_offset_parameters() {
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
            schema: Some("sales".into()),
            name: "customers".into(),
        };
        let keys = ["tenant_id".into(), "customer_id".into()];
        let values = [
            vec![Value::Text("tenant-a".into()), Value::Text("customer-1".into())],
            vec![Value::Text("tenant-b".into()), Value::Text("customer-2".into())],
        ];

        let (sql, params) = batch_statement(
            "postgres",
            &table,
            &[column("tenant_id"), column("customer_id"), column("name")],
            &keys,
            "name",
            &values,
        )
        .unwrap();

        assert!(sql.contains("\"tenant_id\" = $1 AND \"customer_id\" = $2"));
        assert!(sql.contains("\"tenant_id\" = $3 AND \"customer_id\" = $4"));
        assert_eq!(
            params,
            [
                Value::Text("tenant-a".into()),
                Value::Text("customer-1".into()),
                Value::Text("tenant-b".into()),
                Value::Text("customer-2".into()),
            ]
        );
    }

    #[test]
    fn composite_batches_reject_incomplete_or_unbounded_keys() {
        assert_eq!(batch_capacity(4), Some(225));
        assert_eq!(batch_capacity(0), None);
        assert_eq!(batch_capacity(MAX_LABEL_BIND_PARAMS + 1), None);
    }

    #[test]
    fn composite_label_results_require_one_match_for_the_complete_key() {
        let rows = [
            (
                vec![Value::Text("tenant-a".into()), Value::Text("customer-1".into())],
                "Ada".into(),
            ),
            (
                vec![Value::Text("tenant-a".into()), Value::Text("customer-1".into())],
                "Ambiguous".into(),
            ),
            (
                vec![Value::Text("tenant-b".into()), Value::Text("customer-1".into())],
                "Grace".into(),
            ),
        ];

        assert_eq!(
            unique_labels(rows),
            [(
                vec![Value::Text("tenant-b".into()), Value::Text("customer-1".into())],
                "Grace".into(),
            )]
        );
    }
}
