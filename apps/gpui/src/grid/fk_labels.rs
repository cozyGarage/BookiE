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
    let structure = session.table_structure_controlled(table, cancel)?;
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
        let Some(label_cell) = source_columns.last().copied() else {
            continue;
        };
        let target = bookie_core::TableInfo {
            schema: fk.ref_schema.clone().or_else(|| table.schema.clone()),
            name: fk.ref_table.clone(),
        };
        let Ok(columns) = session.table_columns_controlled(&target, cancel) else {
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
                    labels.insert(*index, label_cell, &source_columns, key, label.clone());
                }
            }
        }
    }
    if cancel.is_cancelled() {
        return Err("Canceled foreign key labels".into());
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
    pub(crate) fn cancel_fk_labels(&mut self) {
        if self.fk_label_requests.request.take().is_some() {
            self.fk_label_work.invalidate();
        }
    }

    fn can_load_fk_labels(&self) -> bool {
        self.fonts.settings.foreign_key_labels
            && !self.grid_is_query
            && matches!(self.tabs.current(), bookie_gpui::shell::Tab::Table(table) if *table == self.catalog.grid_table)
    }

    pub(crate) fn start_fk_labels(&mut self, cx: &mut Context<Self>) {
        let window = self.grid.pager.window();
        self.start_fk_labels_for(batch_range(window.start, window.end).collect(), cx);
    }

    pub(crate) fn start_fk_labels_for(&mut self, indices: Vec<u64>, cx: &mut Context<Self>) {
        if !self.can_load_fk_labels() {
            self.cancel_fk_labels();
            return;
        }
        let indices = requested_indices(indices, self.grid.source.total());
        if indices.is_empty()
            || self
                .fk_label_requests
                .failed
                .as_ref()
                .is_some_and(|failed| std::sync::Arc::ptr_eq(failed, &self.grid.source))
        {
            return;
        }
        if self.fk_label_requests.covers(&self.grid.source, &indices) {
            return;
        }
        let Some(session) = self.live.clone() else { return };
        self.fk_label_work.invalidate();
        self.fk_label_work.cancel = tokio_util::sync::CancellationToken::new();
        self.fk_label_requests.request = Some((self.grid.source.clone(), indices.clone()));
        let generation = self.fk_label_work.generation;
        let cancel = self.fk_label_work.cancel.clone();
        let table = self.catalog.grid_table.clone();
        let source = self.grid.source.clone();
        let requested_indices = indices.clone();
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
                    || !this.can_load_fk_labels()
                    || this.catalog.grid_table != table
                    || !std::sync::Arc::ptr_eq(&this.grid.source, &source)
                {
                    return;
                }
                if let Ok(labels) = result {
                    if labels.incomplete {
                        this.fk_label_requests
                            .record_incomplete(source.clone(), requested_indices.clone());
                    }
                    this.table(cx).update(cx, |table, cx| {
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

impl LabelRequests {
    fn covers(&self, source: &bookie_gpui::source::Source, indices: &[u64]) -> bool {
        self.request.as_ref().is_some_and(|(requested_source, previous)| {
            std::sync::Arc::ptr_eq(requested_source, source) && indices.iter().all(|index| previous.contains(index))
        })
    }

    fn record_incomplete(&mut self, source: bookie_gpui::source::Source, indices: Vec<u64>) {
        self.request = Some((source, indices));
    }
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

    fn composite_foreign_key_fixture() -> tempfile::NamedTempFile {
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
        std::fs::create_dir_all(&target).expect("create target directory for SQLite fixture");
        let fixture = tempfile::Builder::new()
            .suffix(".sqlite")
            .tempfile_in(target)
            .expect("create SQLite fixture");
        bookie_app_services::service_runtime::block_on(async {
            let registry = drivers_registry::default_registry();
            let driver = registry.get("sqlite").expect("SQLite driver");
            let connection = driver
                .connect(bookie_core::ConnectOptions {
                    database: fixture.path().to_string_lossy().into_owned(),
                    ..Default::default()
                })
                .await
                .expect("open SQLite fixture");
            for statement in [
                "PRAGMA foreign_keys = ON",
                "CREATE TABLE parent (tenant_id INTEGER NOT NULL, id INTEGER NOT NULL, name TEXT NOT NULL, PRIMARY KEY (tenant_id, id))",
                "CREATE TABLE child (id INTEGER PRIMARY KEY, tenant_id INTEGER NOT NULL, parent_id INTEGER NOT NULL, FOREIGN KEY (tenant_id, parent_id) REFERENCES parent (tenant_id, id))",
                "INSERT INTO parent VALUES (3, 12, 'Ada')",
                "INSERT INTO parent VALUES (4, 12, 'Grace')",
                "INSERT INTO child VALUES (1, 3, 12)",
                "INSERT INTO child VALUES (2, 4, 12)",
            ] {
                connection
                    .execute_controlled(
                        statement,
                        &bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(5)),
                    )
                    .await
                    .expect("prepare SQLite fixture");
            }
            connection.close().await.map_err(|error| error.to_string())
        })
        .expect("initialize SQLite fixture");
        fixture
    }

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
    fn an_incomplete_label_lookup_does_not_retry_the_same_window() {
        let source: bookie_gpui::source::Source = std::sync::Arc::new(bookie_gpui::source::Synthetic::new(3));
        let indices = vec![0, 1, 2];
        let mut requests = LabelRequests {
            request: Some((source.clone(), indices.clone())),
            failed: None,
        };

        requests.record_incomplete(source.clone(), indices.clone());

        assert!(
            requests.covers(&source, &indices),
            "the same rows are not scheduled again after an incomplete lookup"
        );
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
            ddl_data_type: None,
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
            ddl_data_type: None,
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

    #[test]
    fn a_composite_foreign_key_fetches_a_label_without_replacing_the_raw_id() {
        let fixture = composite_foreign_key_fixture();
        let session =
            bookie_gpui::live::LiveSession::open(&bookie_gpui::live::Origin::File(fixture.path().to_path_buf()))
                .expect("open live SQLite session");
        let table = bookie_core::TableInfo {
            schema: None,
            name: "child".into(),
        };
        let source: bookie_gpui::source::Source = std::sync::Arc::new(
            session
                .load_table_controlled(&table, 100, &tokio_util::sync::CancellationToken::new())
                .expect("load child table"),
        );
        let parent_id = source
            .columns()
            .iter()
            .position(|column| column.name == "parent_id")
            .expect("parent_id column");
        let row = source.row(0);
        let structure = session.table_structure(&table).expect("load child structure");
        assert_eq!(structure.foreign_keys.len(), 1, "{structure:?}");
        let foreign_key = &structure.foreign_keys[0];
        let target = bookie_core::TableInfo {
            schema: foreign_key.ref_schema.clone().or_else(|| table.schema.clone()),
            name: foreign_key.ref_table.clone(),
        };
        let columns = session.table_columns(&target).expect("load parent columns");
        let label_column = display_column(&columns, &foreign_key.ref_columns).expect("display column");
        let source_keys = source_column_indices(source.columns(), &foreign_key.columns).expect("source key columns");
        let label_cell = *source_keys.last().expect("composite FK display cell");
        let key_values = source_key_values(&source, 0, &source_keys).expect("source key values");
        assert_eq!(
            load_batch(
                &session,
                &target,
                &columns,
                &foreign_key.ref_columns,
                &label_column.name,
                std::slice::from_ref(&key_values),
                &tokio_util::sync::CancellationToken::new(),
            )
            .expect("run label query"),
            [(key_values, "Ada".into())]
        );
        let labels = load_labels(
            &session,
            &table,
            source,
            vec![0],
            &tokio_util::sync::CancellationToken::new(),
        )
        .expect("load FK labels");

        assert_eq!(row.get(parent_id), Some(&Value::Int(12)));
        assert_eq!(
            labels.get(0, label_cell, &row[label_cell], |key_column| row
                .get(key_column)
                .cloned()),
            Some("Ada")
        );
        assert_eq!(row.get(parent_id), Some(&Value::Int(12)));
    }

    #[gpui::test]
    fn leaving_the_table_cancels_label_work_and_blocks_hidden_lookups(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.fonts.settings.foreign_key_labels = true;
                view.start_fk_labels(cx);
                let cancel = view.fk_label_work.cancel.clone();
                assert!(!cancel.is_cancelled());
                assert!(view.fk_label_requests.request.is_some());

                view.tabs.open_home();
                view.sync_grid_owner();
                assert!(
                    cancel.is_cancelled(),
                    "the hidden table no longer owns the label request"
                );

                view.start_fk_labels_for(vec![0], cx);
                assert!(view.fk_label_requests.request.is_none());

                view.select_tab(1, window, cx);
                assert!(!view.fk_label_work.cancel.is_cancelled());
                assert!(view.fk_label_requests.request.is_some());
            })
        });
    }

    #[gpui::test]
    fn composite_foreign_key_labels_load_into_the_visible_grid(cx: &mut gpui::TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        let fixture = composite_foreign_key_fixture();
        let origin = bookie_gpui::live::Origin::File(fixture.path().to_path_buf());
        let session = std::sync::Arc::new(bookie_gpui::live::LiveSession::open(&origin).expect("open fixture"));
        let tables = session.tables();
        let table = tables
            .iter()
            .find(|table| table.name == "child")
            .cloned()
            .expect("child table");
        let live = std::sync::Arc::new(session.load_table(&table, 100).expect("load child table"));
        let (view, cx) = crate::ui_tests::test_kit::add_rooted_grid(cx, move |window, cx| {
            let mut view = GridView::with_source(live.clone(), std::time::Instant::now(), window, cx);
            view.fonts.settings.foreign_key_labels = true;
            view.attach_live_and_start_fk_labels(live, cx);
            view
        });
        view.update(cx, |view, cx| view.request_connection_info(cx));

        let (table, row) = view.read_with(cx, |view, app| (view.table(app).clone(), view.grid.source.row(0)));
        crate::ui_tests::test_kit::until_entity(&table, cx, "composite foreign-key labels", |table| {
            table
                .delegate()
                .fk_labels
                .get(0, 2, &row[2], |column| row.get(column).cloned())
                .is_some()
        });
        cx.update(|window, cx| window.render_frame(cx));
        let cell = cx
            .debug_bounds("fk-display-cell-0-2")
            .expect("the foreign-key cell is rendered");
        let value = cx
            .debug_bounds("fk-display-value-0-2")
            .expect("the raw key is rendered");
        let label = cx
            .debug_bounds("fk-display-label-0")
            .expect("the composite label is rendered");
        assert!(
            label.size.width > gpui::px(0.0),
            "the label has visible width: {label:?}"
        );
        assert!(
            label.left() >= cell.left() && label.right() <= cell.right(),
            "the label remains inside its value cell: label={label:?}, cell={cell:?}"
        );
        assert!(
            label.top() >= cell.top() && label.bottom() <= cell.bottom(),
            "the label remains inside its value cell vertically: label={label:?}, cell={cell:?}"
        );
        assert_eq!(
            label.top(),
            value.top(),
            "the label must share the raw key's row instead of increasing cell height: label={label:?}, value={value:?}"
        );
        assert!(
            value.right() <= label.left(),
            "the display label follows the raw key without overlap: value={value:?}, label={label:?}"
        );
        assert_eq!(
            view.read_with(cx, |view, app| {
                let row = view.grid.source.row(0);
                view.table(app)
                    .read(app)
                    .delegate()
                    .fk_labels
                    .get(0, 2, &row[2], |column| row.get(column).cloned())
                    .map(str::to_owned)
            })
            .as_deref(),
            Some("Ada")
        );
        assert_eq!(
            view.read_with(cx, |view, app| {
                let row = view.grid.source.row(1);
                view.table(app)
                    .read(app)
                    .delegate()
                    .fk_labels
                    .get(1, 2, &row[2], |column| row.get(column).cloned())
                    .map(str::to_owned)
            })
            .as_deref(),
            Some("Grace")
        );
    }

    #[gpui::test]
    fn the_display_label_is_visual_only_for_edit_copy_and_export(cx: &mut gpui::TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        let path = crate::ui_tests::test_kit::orders();
        let (view, cx) = crate::write::save_ui_tests::saving_view(cx, &path);
        let (source, column, raw_text) = view.read_with(cx, |view, _| {
            let column = view
                .grid
                .source
                .columns()
                .iter()
                .position(|column| column.name == "customer")
                .expect("customer column");
            let row = view.grid.source.row(0);
            (
                view.grid.source.clone(),
                column,
                bookie_gpui::preview::cell_preview(&row[column]),
            )
        });
        view.update(cx, |view, cx| {
            view.fonts.settings.foreign_key_labels = true;
            view.table(cx).update(cx, |table, _| {
                let labels = &mut table.delegate_mut().fk_labels;
                *labels = ForeignKeyLabels::for_source(source.clone());
                labels.insert(
                    0,
                    column,
                    &[column],
                    &[view.grid.source.row(0)[column].clone()],
                    "DISPLAY ONLY".into(),
                );
            });
            view.click_row(0, false);
        });
        cx.update(|window, cx| window.render_frame(cx));
        assert!(cx.debug_bounds("fk-display-label-0").is_some());

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.start_edit_mode(0, column, crate::grid_edit::EditMode::Full, window, cx);
                assert_eq!(
                    view.grid
                        .cell_edit
                        .active
                        .as_ref()
                        .map(|editing| editing.original.as_str()),
                    Some(raw_text.as_str()),
                    "the editor starts from the typed source value, not its display label; status: {}",
                    view.status
                );
            })
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();

        view.update(cx, |view, cx| view.copy_selection(false, cx));
        cx.run_until_parked();
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert!(copied.as_deref().is_some_and(|text| text.contains(&raw_text)));
        assert!(copied.as_deref().is_some_and(|text| !text.contains("DISPLAY ONLY")));

        view.update(cx, |view, cx| view.export_selection_or_page(cx));
        cx.run_until_parked();
        let exported = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert!(exported.as_deref().is_some_and(|text| text.contains(&raw_text)));
        assert!(exported.as_deref().is_some_and(|text| !text.contains("DISPLAY ONLY")));
    }
}

#[cfg(test)]
#[path = "fk_labels_postgres_tests.rs"]
mod postgres_tests;
