use bookie_app_services::foreign_key_nav::{ReferencedRowTarget, referencing_targets};
use bookie_app_services::result_copy::{self, CopyContext, CopyFormat};
use bookie_core::{ForeignKeyInfo, InboundForeignKeyInfo, TableInfo, Value};
use gpui::Context;
use tokio_util::sync::CancellationToken;

use crate::{GridView, Ticket};

pub(crate) const REFERENCE_COUNT_CAP: usize = 1_000;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TableKeys {
    pub table: TableInfo,
    pub foreign_key_columns: Vec<String>,
    pub referenced_by: Vec<InboundForeignKeyInfo>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReferenceCount {
    pub label: String,
    pub count: Result<(usize, bool), String>,
    pub sql: String,
    pub params: Vec<Value>,
}

#[derive(Default)]
pub(crate) struct RowInspector {
    pub json: bool,
    pub keys: Option<TableKeys>,
    keys_requested: Option<TableInfo>,
    keys_generation: u64,
    pub references: Vec<ReferenceCount>,
    references_for: Option<(TableInfo, u64)>,
    work: Ticket,
}

impl RowInspector {
    pub(crate) fn reset(&mut self) {
        self.keys = None;
        self.keys_requested = None;
        self.keys_generation = self.keys_generation.wrapping_add(1);
        self.references.clear();
        self.references_for = None;
        self.work.invalidate();
    }

    fn accept_keys(&mut self, generation: u64, keys: TableKeys) -> bool {
        if self.keys_generation != generation {
            return false;
        }
        self.keys = Some(keys);
        true
    }
}

impl GridView {
    pub(crate) fn ensure_row_inspector(&mut self, cx: &mut Context<Self>) {
        if self.row_detail_open
            && matches!(self.tabs.current(), crate::Tab::Table(table) if table == &self.catalog.grid_table)
        {
            self.ensure_table_keys(cx);
            self.ensure_row_references(cx);
        }
    }

    fn ensure_table_keys(&mut self, cx: &mut Context<Self>) {
        let Some(live) = self.live.clone() else {
            return;
        };
        let table = self.catalog.grid_table.clone();
        if self.grid_is_query || table.name.is_empty() || self.row_inspector.keys_requested.as_ref() == Some(&table) {
            return;
        }
        self.row_inspector.keys_requested = Some(table.clone());
        self.row_inspector.keys = None;
        self.row_inspector.keys_generation = self.row_inspector.keys_generation.wrapping_add(1);
        let generation = self.row_inspector.keys_generation;
        let supports_keys = drivers_registry::default_registry()
            .get(&live.driver_id)
            .is_some_and(|driver| driver.capabilities().supports_foreign_key_metadata);
        if !supports_keys {
            return;
        }
        cx.spawn(async move |this, cx| {
            let query_session = live.clone();
            let query_table = table.clone();
            let structure = cx
                .background_executor()
                .spawn(async move { query_session.table_structure(&query_table) })
                .await;
            this.update(cx, |this, cx| {
                if !this.is_current_session(&live) || this.catalog.grid_table != table {
                    return;
                }
                if let Ok(structure) = structure {
                    let accepted = this.row_inspector.accept_keys(
                        generation,
                        TableKeys {
                            table,
                            foreign_key_columns: foreign_key_columns(&structure.foreign_keys),
                            referenced_by: structure.referenced_by,
                        },
                    );
                    if accepted {
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn ensure_row_references(&mut self, cx: &mut Context<Self>) {
        let Some(live) = self.live.clone() else {
            return;
        };
        let Some(keys) = self
            .row_inspector
            .keys
            .clone()
            .filter(|keys| keys.table == self.catalog.grid_table)
        else {
            return;
        };
        if !self.row_detail_open || self.grid_is_query || keys.referenced_by.is_empty() {
            return;
        }
        let Some(cursor) = self.grid(cx).cell_cursor else {
            return;
        };
        let source_row = self.source_row(self.base(cx) + cursor.row as u64, cx);
        let wanted = (keys.table.clone(), source_row);
        if self.row_inspector.references_for.as_ref() == Some(&wanted) {
            return;
        }
        self.row_inspector.references_for = Some(wanted);
        self.row_inspector.references.clear();
        let generation = self.row_inspector.work.next();
        let cancel = CancellationToken::new();
        self.row_inspector.work.cancel = cancel.clone();
        let names = self.column_names(cx);
        let row: Vec<(String, Value)> = names.into_iter().zip(self.grid(cx).source.row(source_row)).collect();
        cx.spawn(async move |this, cx| {
            let query_session = live.clone();
            let counted = cx
                .background_executor()
                .spawn(async move { count_references(&query_session, &keys.referenced_by, &row, &cancel) })
                .await;
            this.update(cx, |this, cx| {
                if this.row_inspector.work.is_current(generation) && this.is_current_session(&live) {
                    this.row_inspector.references = counted;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn open_reference(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(reference) = self.row_inspector.references.get(index).cloned() else {
            return;
        };
        self.run_sql_with(reference.sql, reference.params, cx);
    }

    pub(crate) fn row_detail_json_text(&self, cx: &gpui::App) -> Option<String> {
        let cursor = self.grid(cx).cell_cursor?;
        let source_row = self.source_row(self.base(cx) + cursor.row as u64, cx);
        let mut row = self.grid(cx).source.available_row(source_row)?.into_owned();
        for (column, value) in row.iter_mut().enumerate() {
            if let Some(edited) = self.cell_edit(cx).edits.get(&(source_row, column)) {
                *value = edited.clone();
            }
        }
        let columns = bookie_gpui::core_bridge::column_infos_for(self.grid(cx).source.columns());
        let driver_id = self.live.as_ref().map_or("postgres", |live| live.driver_id.as_str());
        let context = CopyContext {
            columns: &columns,
            driver_id,
            target: None,
            column: 0,
        };
        let copied = result_copy::render(CopyFormat::Json, &context, &[row]).ok()?;
        Some(pretty_single_row(&copied.text))
    }

    pub(crate) fn follows_link(&self, column: usize, modifiers: gpui::Modifiers, cx: &gpui::App) -> bool {
        let control = modifiers.control || (cfg!(target_os = "macos") && modifiers.platform);
        control && !modifiers.shift && !modifiers.alt && self.link_columns(cx).get(column).copied().unwrap_or(false)
    }

    pub(crate) fn link_columns(&self, cx: &gpui::App) -> Vec<bool> {
        let Some(keys) = self
            .row_inspector
            .keys
            .as_ref()
            .filter(|keys| keys.table == self.catalog.grid_table)
        else {
            return Vec::new();
        };
        if self.grid_is_query || self.grid(cx).compare.is_some() {
            return Vec::new();
        }
        self.grid(cx)
            .source
            .columns()
            .iter()
            .map(|column| keys.foreign_key_columns.contains(&column.name))
            .collect()
    }
}

pub(crate) fn foreign_key_columns(keys: &[ForeignKeyInfo]) -> Vec<String> {
    let mut columns: Vec<String> = keys.iter().flat_map(|key| key.columns.iter().cloned()).collect();
    columns.sort();
    columns.dedup();
    columns
}

fn count_references(
    live: &std::sync::Arc<bookie_gpui::live::LiveSession>,
    inbound: &[InboundForeignKeyInfo],
    row: &[(String, Value)],
    cancel: &CancellationToken,
) -> Vec<ReferenceCount> {
    let targets = match referencing_targets(inbound, row) {
        Ok(targets) => targets,
        Err(message) => {
            return vec![ReferenceCount {
                label: "Referenced by".into(),
                count: Err(message),
                sql: String::new(),
                params: Vec::new(),
            }];
        }
    };
    targets
        .into_iter()
        .take_while(|_| !cancel.is_cancelled())
        .map(|target| {
            let label = format!("{} ({})", target.table, target.foreign_key);
            match reference_statements(live, &target) {
                Ok(((sql, params), (probe, probe_params))) => {
                    let count = live
                        .run_query_bound(&probe, &probe_params, REFERENCE_COUNT_CAP as u64 + 1, cancel)
                        .map(|table| {
                            let rows =
                                usize::try_from(bookie_gpui::source::ResultSource::total(&table)).unwrap_or(usize::MAX);
                            (
                                rows.min(REFERENCE_COUNT_CAP),
                                rows > REFERENCE_COUNT_CAP || bookie_gpui::source::ResultSource::is_partial(&table),
                            )
                        });
                    ReferenceCount {
                        label,
                        count,
                        sql,
                        params,
                    }
                }
                Err(message) => ReferenceCount {
                    label,
                    count: Err(message),
                    sql: String::new(),
                    params: Vec::new(),
                },
            }
        })
        .collect()
}

type Statement = (String, Vec<Value>);

fn reference_statements(
    live: &bookie_gpui::live::LiveSession,
    target: &ReferencedRowTarget,
) -> Result<(Statement, Statement), String> {
    let table = TableInfo {
        schema: target.schema.clone(),
        name: target.table.clone(),
    };
    let columns = live.table_columns(&table)?;
    let statements = target.statements(&live.driver_id, &columns)?;
    Ok((
        (statements.select, statements.params.clone()),
        (statements.exists, statements.params),
    ))
}

pub(crate) fn pretty_single_row(json: &str) -> String {
    const MAX_FORMAT_BYTES: usize = 1024 * 1024;
    if json.len() > MAX_FORMAT_BYTES {
        return json.to_owned();
    }
    let input = match serde_json::from_str::<Vec<&serde_json::value::RawValue>>(json) {
        Ok(rows) if rows.len() == 1 => rows[0].get(),
        _ => json,
    };
    bookie_app_services::json_format::pretty_json(input, MAX_FORMAT_BYTES).unwrap_or_else(|_| input.to_owned())
}

pub(crate) fn count_label(count: &Result<(usize, bool), String>) -> String {
    match count {
        Ok((rows, true)) => format!("{}+ rows", bookie_gpui::counts::thousands(*rows as u64)),
        Ok((1, false)) => "1 row".into(),
        Ok((rows, false)) => bookie_gpui::counts::count_noun(*rows as u64, "row", "rows"),
        Err(message) => message.clone(),
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn late_table_metadata_cannot_replace_the_reloaded_table_metadata() {
        let mut inspector = RowInspector::default();
        let stale = inspector.keys_generation;
        inspector.reset();
        let current = inspector.keys_generation;
        let keys = TableKeys {
            table: TableInfo {
                schema: None,
                name: "orders".into(),
            },
            foreign_key_columns: vec!["new".into()],
            referenced_by: Vec::new(),
        };
        assert!(inspector.accept_keys(current, keys.clone()));
        let mut old = keys.clone();
        old.foreign_key_columns = vec!["old".into()];
        assert!(!inspector.accept_keys(stale, old));
        assert_eq!(inspector.keys, Some(keys));
    }
}
