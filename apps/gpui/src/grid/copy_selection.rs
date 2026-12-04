use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use bookie_core::{ColumnInfo, QueryRowSet, TableInfo};

use crate::*;

pub(crate) struct SelectedRows<'a> {
    rows: Vec<Cow<'a, [Cell]>>,
}

impl QueryRowSet for SelectedRows<'_> {
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn row(&self, index: usize) -> Option<&[Cell]> {
        self.rows.get(index).map(Cow::as_ref)
    }
}

struct CopyRows {
    source: Option<bookie_gpui::source::Source>,
    indices: Vec<u64>,
    edits: HashMap<(u64, usize), Cell>,
    streamed: Option<bookie_gpui::streamed_source::StreamedRows>,
}

impl CopyRows {
    fn capture(view: &GridView, indices: impl Iterator<Item = u64>, unavailable: &str) -> Result<Self, String> {
        let indices: Vec<_> = indices.map(|index| view.source_row(index)).collect();
        let streamed = view
            .grid
            .source
            .streamed()
            .map(|source| source.snapshot_rows(&indices).ok_or_else(|| unavailable.to_string()))
            .transpose()?;
        let selected: HashSet<_> = indices.iter().copied().collect();
        let edits = view
            .grid
            .cell_edit
            .edits
            .iter()
            .filter(|((row, _), _)| selected.contains(row))
            .map(|(key, value)| (*key, value.clone()))
            .collect();
        Ok(Self {
            source: streamed.is_none().then(|| view.grid.source.clone()),
            indices,
            edits,
            streamed,
        })
    }

    fn load(
        self,
        cancel: &tokio_util::sync::CancellationToken,
        unavailable: &str,
    ) -> Result<SelectedRows<'static>, String> {
        let Self {
            source,
            indices,
            edits,
            streamed,
        } = self;
        let mut rows = Vec::with_capacity(indices.len());
        for (index, source_row) in indices.into_iter().enumerate() {
            if cancel.is_cancelled() {
                return Err("Canceled the copy".into());
            }
            let mut row = if let Some(streamed) = &streamed {
                streamed.row(index).ok_or_else(|| unavailable.to_string())?.to_vec()
            } else {
                source
                    .as_ref()
                    .and_then(|source| source.available_row(source_row))
                    .ok_or_else(|| unavailable.to_string())?
                    .into_owned()
            };
            for (column, cell) in row.iter_mut().enumerate() {
                if let Some(edited) = edits.get(&(source_row, column)) {
                    *cell = edited.clone();
                }
            }
            rows.push(Cow::Owned(row));
        }
        Ok(SelectedRows { rows })
    }
}

fn tsv_clipboard_item(
    columns: &[ColumnInfo],
    rows: &SelectedRows<'_>,
    with_headers: bool,
) -> Result<ClipboardItem, String> {
    let text = result_copy::clipboard_tsv(columns, rows, with_headers)?;
    Ok(
        match bookie_app_services::clipboard_grid::exact_grid_metadata(columns, rows, with_headers) {
            Some(metadata) => ClipboardItem::new_string_with_metadata(text, metadata),
            None => ClipboardItem::new_string(text),
        },
    )
}

impl GridView {
    pub(crate) fn selected_row_set(&self, selection: Selection) -> Option<SelectedRows<'_>> {
        self.row_set(selection.first()..=selection.last())
    }

    fn row_set(&self, indices: impl Iterator<Item = u64>) -> Option<SelectedRows<'_>> {
        let edited_rows: HashSet<_> = self.grid.cell_edit.edits.keys().map(|(row, _)| *row).collect();
        let rows = indices
            .map(|index| {
                let source_row = self.source_row(index);
                let mut row = self.grid.source.available_row(source_row)?;
                if edited_rows.contains(&source_row) {
                    for (column, cell) in row.to_mut().iter_mut().enumerate() {
                        if let Some(edited) = self.grid.cell_edit.edits.get(&(source_row, column)) {
                            *cell = edited.clone();
                        }
                    }
                }
                Some(row)
            })
            .collect::<Option<_>>()?;
        Some(SelectedRows { rows })
    }

    pub(crate) fn selected_rows(&self, selection: Selection) -> Vec<Vec<Cell>> {
        self.collect_rows(selection.first()..=selection.last())
    }

    fn collect_rows(&self, indices: impl Iterator<Item = u64>) -> Vec<Vec<Cell>> {
        indices
            .map(|index| {
                let source = self.source_row(index);
                let mut row = self.grid.source.row(source);
                for (column, cell) in row.iter_mut().enumerate() {
                    if let Some(edited) = self.grid.cell_edit.edits.get(&(source, column)) {
                        *cell = edited.clone();
                    }
                }
                row
            })
            .collect()
    }

    pub(crate) fn copy_selection(&mut self, with_headers: bool, cx: &mut Context<Self>) {
        let Some(selection) = self.grid.selection else { return };
        if !selection.copyable() {
            self.status = selection.label();
            return;
        }
        let columns = column_infos_for(self.grid.source.columns());
        let Some(rows) = self.selected_row_set(selection) else {
            self.status = "Some selected rows are unavailable. Load their pages before copying".into();
            return;
        };
        let item = tsv_clipboard_item(&columns, &rows, with_headers);
        if !self.write_tsv_clipboard(item, cx) {
            return;
        }
        let noun = if selection.count() == 1 { "row" } else { "rows" };
        self.status = format!(
            "Copied {} {noun}{}",
            selection.count(),
            if with_headers { " with headers" } else { "" }
        );
    }

    pub(crate) fn copy_column_values(&mut self, source_col: usize, cx: &mut Context<Self>) {
        if self.grid.compare.is_some() {
            return;
        }
        let page = self.page_window();
        let Some(column) = column_infos_for(self.grid.source.columns()).into_iter().nth(source_col) else {
            return;
        };
        let Some(set) = self.row_set(page.clone()) else {
            self.status = "Some rows are unavailable. Load their pages before copying".into();
            return;
        };
        if set.rows.is_empty() {
            self.status = format!("No values to copy from {}", column.name);
            return;
        }
        let values = SelectedRows {
            rows: set
                .rows
                .into_iter()
                .map(|row| match row {
                    Cow::Borrowed(row) => Cow::Borrowed(row.get(source_col).map_or(&[][..], std::slice::from_ref)),
                    Cow::Owned(row) => Cow::Owned(row.into_iter().nth(source_col).into_iter().collect()),
                })
                .collect(),
        };
        let count = values.rows.len();
        let item = tsv_clipboard_item(std::slice::from_ref(&column), &values, false);
        if !self.write_tsv_clipboard(item, cx) {
            return;
        }
        self.status = format!(
            "Copied {} {} from {}",
            count,
            bookie_gpui::messages::noun(count as u64, "value", "values"),
            column.name
        );
    }

    fn write_tsv_clipboard(&mut self, item: Result<ClipboardItem, String>, cx: &mut Context<Self>) -> bool {
        match item {
            Ok(item) => {
                self.tool_jobs.entry(ToolKind::ClipboardCopy).or_default().invalidate();
                cx.write_to_clipboard(item);
                true
            }
            Err(message) => {
                self.status = message;
                false
            }
        }
    }

    pub(crate) fn table_sql_columns(&self, table: &TableInfo) -> Result<Vec<ColumnInfo>, &'static str> {
        let metadata = self
            .live
            .as_ref()
            .and_then(|live| live.cached_columns(table))
            .ok_or("Table column metadata is unavailable; reload the table")?;
        let columns = self.grid.source.columns();
        let changed = "Table columns changed; reload the table before producing SQL";
        if metadata.len() != columns.len() {
            return Err(changed);
        }
        let mut by_name = HashMap::with_capacity(metadata.len());
        for column in metadata {
            if by_name.insert(column.name.clone(), column).is_some() {
                return Err(changed);
            }
        }
        columns
            .iter()
            .map(|column| {
                by_name
                    .remove(&column.name)
                    .filter(|info| info.primary_key == column.primary_key)
                    .ok_or(changed)
            })
            .collect()
    }

    pub(crate) fn copy_selection_as(&mut self, format: CopyFormat, cx: &mut Context<Self>) {
        let table_only = matches!(
            format,
            CopyFormat::Insert
                | CopyFormat::Update
                | CopyFormat::Delete
                | CopyFormat::Select
                | CopyFormat::Upsert
                | CopyFormat::WhereClause
        );
        if table_only && (self.grid_is_query || self.catalog.tables.is_empty()) {
            let name = match format {
                CopyFormat::Update => "UPDATE",
                CopyFormat::Delete => "DELETE",
                CopyFormat::Select => "SELECT",
                CopyFormat::Upsert => "upsert",
                CopyFormat::WhereClause => "WHERE",
                _ => "INSERT",
            };
            self.status = format!("Copy as {name} is available for table rows only");
            return;
        }
        let Some(selection) = self.grid.selection else { return };
        if !selection.copyable() {
            self.status = selection.label();
            return;
        }
        let columns = if table_only {
            match self.table_sql_columns(&self.catalog.grid_table) {
                Ok(columns) => columns,
                Err(message) => {
                    self.status = message.into();
                    return;
                }
            }
        } else {
            column_infos_for(self.grid.source.columns())
        };
        if matches!(
            format,
            CopyFormat::Update | CopyFormat::Delete | CopyFormat::Select | CopyFormat::Upsert | CopyFormat::WhereClause
        ) && (selection.first()..=selection.last()).any(|index| {
            let row = self.source_row(index);
            columns
                .iter()
                .enumerate()
                .any(|(column, info)| info.primary_key && self.grid.cell_edit.edits.contains_key(&(row, column)))
        }) {
            self.status = "Save or discard primary-key edits before copying SQL".into();
            return;
        }
        let rows = match CopyRows::capture(
            self,
            selection.first()..=selection.last(),
            "Some selected rows are unavailable. Load their pages before copying",
        ) {
            Ok(rows) => rows,
            Err(message) => {
                self.status = message;
                return;
            }
        };
        let driver_id = self
            .live
            .as_ref()
            .map_or_else(|| "postgres".to_string(), |session| session.driver_id.clone());
        let target = (!self.grid_is_query).then(|| self.catalog.grid_table.clone());
        let column = self.grid.cell_cursor.map_or(0, |cursor| cursor.column);
        let csv = self.csv_options();
        let count = selection.count();
        self.status = "Preparing clipboard copy…".into();
        cx.notify();
        self.begin_background_with_context(
            Work::Tool(ToolKind::ClipboardCopy),
            cx,
            move |cancel| {
                let rows = rows.load(
                    &cancel,
                    "Some selected rows are unavailable. Load their pages before copying",
                )?;
                let context = CopyContext {
                    columns: &columns,
                    driver_id: &driver_id,
                    target,
                    column,
                };
                result_copy::render_with(format, &context, &rows, &csv).map(|copied| (copied.text, copied.note))
            },
            move |this, result, cx| match result {
                Ok((text, note)) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    let noun = if count == 1 { "row" } else { "rows" };
                    this.status = match note {
                        Some(note) => format!("Copied {count} {noun} ({note})"),
                        None => format!("Copied {count} {noun}"),
                    };
                }
                Err(message) => this.status = message,
            },
        );
    }

    pub(crate) fn csv_options(&self) -> bookie_core::export::CsvOptions {
        bookie_core::export::CsvOptions {
            custom_delimiter: self.export.csv_delimiter.clone(),
            ..Default::default()
        }
    }

    pub(crate) fn set_csv_delimiter(&mut self) {
        match self.palette.delimiter.clone() {
            Some((_, Ok(delimiter))) => self.set_csv_delimiter_to(Some(delimiter)),
            Some((_, Err(error))) => {
                self.status = format!(
                    "CSV delimiter refused: {}",
                    bookie_gpui::csv_delimiter::error_label(error)
                );
            }
            None => {}
        }
    }

    pub(crate) fn set_csv_delimiter_to(&mut self, delimiter: Option<bookie_core::export::CustomDelimiter>) {
        self.status = match &delimiter {
            Some(delimiter) => format!("CSV delimiter set to \"{}\"", delimiter.as_str()),
            None => "CSV delimiter reset to the comma".into(),
        };
        self.export.csv_delimiter = delimiter;
    }

    pub(crate) fn set_export_limit(&mut self) {
        match self.palette.limit.clone() {
            Some((_, Ok(limit))) => self.set_export_limit_to(Some(limit)),
            Some((_, Err(()))) => {
                self.status = format!("Export limit refused: {}", bookie_gpui::export_limit::error_label());
            }
            None => {}
        }
    }

    pub(crate) fn set_export_limit_to(&mut self, limit: Option<usize>) {
        self.status = match limit {
            Some(limit) => format!(
                "Export limit set to {}",
                bookie_gpui::counts::count_noun(limit as u64, "row", "rows")
            ),
            None => "Export limit removed".into(),
        };
        self.export.limit = limit;
    }

    fn export_bounds(&mut self) -> Option<(u64, u64, bool)> {
        let (start, count) = if let Some(selection) = self.grid.selection {
            if !selection.copyable() {
                self.status = selection.label();
                return None;
            }
            (selection.first(), selection.count())
        } else {
            let page = self.page_window();
            if page.is_empty() {
                self.status = "No rows to export".into();
                return None;
            }
            (page.start, page.end - page.start)
        };
        let limit = self.export.limit.map_or(count, |limit| count.min(limit as u64));
        Some((start, limit, limit < count))
    }

    #[cfg(test)]
    pub(crate) fn rows_for_export(&mut self) -> Option<(Vec<Vec<Cell>>, u64, bool)> {
        let (start, limit, cut) = self.export_bounds()?;
        let Some(rows) = self.row_set((0..limit).map(|offset| start + offset)) else {
            self.status = "Some rows are unavailable. Load their pages before exporting".into();
            return None;
        };
        Some((rows.rows.into_iter().map(Cow::into_owned).collect(), limit, cut))
    }

    pub(crate) fn export_selection_or_page(&mut self, cx: &mut Context<Self>) {
        let Some((start, count, cut)) = self.export_bounds() else {
            return;
        };
        let rows = match CopyRows::capture(
            self,
            (0..count).map(|offset| start + offset),
            "Some rows are unavailable. Load their pages before exporting",
        ) {
            Ok(rows) => rows,
            Err(message) => {
                self.status = message;
                return;
            }
        };
        let driver_id = self
            .live
            .as_ref()
            .map_or_else(|| "postgres".to_string(), |session| session.driver_id.clone());
        let columns = column_infos_for(self.grid.source.columns());
        let target = (!self.grid_is_query).then(|| self.catalog.grid_table.clone());
        let column = self.grid.cell_cursor.map_or(0, |cursor| cursor.column);
        let csv = self.csv_options();
        self.status = "Preparing CSV clipboard copy…".into();
        cx.notify();
        self.begin_background_with_context(
            Work::Tool(ToolKind::ClipboardCopy),
            cx,
            move |cancel| {
                let rows = rows.load(&cancel, "Some rows are unavailable. Load their pages before exporting")?;
                let context = CopyContext {
                    columns: &columns,
                    driver_id: &driver_id,
                    target,
                    column,
                };
                result_copy::render_with(CopyFormat::Csv, &context, &rows, &csv).map(|copied| copied.text)
            },
            move |this, result, cx| match result {
                Ok(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    let noun = bookie_gpui::messages::noun(count, "row", "rows");
                    this.status = if cut {
                        format!(
                            "Exported the first {count} {noun} as CSV to clipboard (export limit reached, more rows were not exported)"
                        )
                    } else {
                        format!("Exported {count} {noun} as CSV to clipboard")
                    };
                }
                Err(message) => this.status = message,
            },
        );
    }
}
