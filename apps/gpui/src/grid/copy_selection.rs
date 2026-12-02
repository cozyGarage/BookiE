use std::borrow::Cow;
use std::collections::HashSet;

use bookie_core::QueryRowSet;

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

impl GridView {
    pub(crate) fn selected_row_set(&self, selection: Selection) -> SelectedRows<'_> {
        let edited_rows: HashSet<_> = self.cell_edit.edits.keys().map(|(row, _)| *row).collect();
        let rows = (selection.first()..=selection.last())
            .map(|index| {
                let source_row = self.source_row(index);
                let mut row = self
                    .source
                    .row_ref(source_row)
                    .map_or_else(|| Cow::Owned(self.source.row(source_row)), Cow::Borrowed);
                if edited_rows.contains(&source_row) {
                    for (column, cell) in row.to_mut().iter_mut().enumerate() {
                        if let Some(edited) = self.cell_edit.edits.get(&(source_row, column)) {
                            *cell = edited.clone();
                        }
                    }
                }
                row
            })
            .collect();
        SelectedRows { rows }
    }

    pub(crate) fn selected_rows(&self, selection: Selection) -> Vec<Vec<Cell>> {
        (selection.first()..=selection.last())
            .map(|index| {
                let source = self.source_row(index);
                let mut row = self.source.row(source);
                for (column, cell) in row.iter_mut().enumerate() {
                    if let Some(edited) = self.cell_edit.edits.get(&(source, column)) {
                        *cell = edited.clone();
                    }
                }
                row
            })
            .collect()
    }

    pub(crate) fn copy_selection(&mut self, with_headers: bool, cx: &mut Context<Self>) {
        let Some(selection) = self.selection else { return };
        if !selection.copyable() {
            self.status = selection.label();
            return;
        }
        let columns = column_infos_for(self.source.columns());
        let rows = self.selected_row_set(selection);
        if self.source.streamed().is_some() && rows.rows.iter().any(|row| row.len() != columns.len()) {
            self.status = "Some selected rows are unavailable. Load their pages before copying".into();
            return;
        }
        let text = result_copy::tsv(&columns, &rows, with_headers);
        let item = match bookie_app_services::clipboard_grid::exact_grid_metadata(&columns, &rows, with_headers) {
            Some(metadata) => ClipboardItem::new_string_with_metadata(text, metadata),
            None => ClipboardItem::new_string(text),
        };
        cx.write_to_clipboard(item);
        let noun = if selection.count() == 1 { "row" } else { "rows" };
        self.status = format!(
            "Copied {} {noun}{}",
            selection.count(),
            if with_headers { " with headers" } else { "" }
        );
    }

    pub(crate) fn copy_selection_as(&mut self, format: CopyFormat, cx: &mut Context<Self>) {
        let table_only = matches!(
            format,
            CopyFormat::Insert | CopyFormat::Update | CopyFormat::Delete | CopyFormat::WhereClause
        );
        if table_only && (self.grid_is_query || self.catalog.tables.is_empty()) {
            let name = match format {
                CopyFormat::Update => "UPDATE",
                CopyFormat::Delete => "DELETE",
                CopyFormat::WhereClause => "WHERE",
                _ => "INSERT",
            };
            self.status = format!("Copy as {name} is available for table rows only");
            return;
        }
        let Some(selection) = self.selection else { return };
        if !selection.copyable() {
            self.status = selection.label();
            return;
        }
        let mut columns = column_infos_for(self.source.columns());
        if table_only {
            let Some(metadata) = self
                .live
                .as_ref()
                .and_then(|live| live.cached_columns(&self.catalog.grid_table))
            else {
                self.status = "Table column metadata is unavailable; reload the table".into();
                return;
            };
            if metadata.len() != columns.len()
                || metadata.iter().filter(|column| column.primary_key).count()
                    != self.source.columns().iter().filter(|column| column.primary_key).count()
            {
                self.status = "Table columns changed; reload before copying SQL".into();
                return;
            }
            for (column, meta) in columns.iter_mut().zip(self.source.columns()) {
                let mut matches = metadata.iter().filter(|candidate| candidate.name == meta.name);
                let Some(info) = matches.next() else {
                    self.status = "Table columns changed; reload before copying SQL".into();
                    return;
                };
                if matches.next().is_some() || info.primary_key != meta.primary_key {
                    self.status = "Table columns changed; reload before copying SQL".into();
                    return;
                }
                *column = info.clone();
            }
            if matches!(
                format,
                CopyFormat::Update | CopyFormat::Delete | CopyFormat::WhereClause
            ) && (selection.first()..=selection.last()).any(|index| {
                let row = self.source_row(index);
                columns
                    .iter()
                    .enumerate()
                    .any(|(column, info)| info.primary_key && self.cell_edit.edits.contains_key(&(row, column)))
            }) {
                self.status = "Save or discard primary-key edits before copying SQL".into();
                return;
            }
        }
        let rows = self.selected_row_set(selection);
        if self.source.streamed().is_some() && rows.rows.iter().any(|row| row.len() != columns.len()) {
            self.status = "Some selected rows are unavailable. Load their pages before copying".into();
            return;
        }
        let driver_id = self
            .live
            .as_ref()
            .map_or_else(|| "postgres".to_string(), |session| session.driver_id.clone());
        let context = CopyContext {
            columns: &columns,
            driver_id: &driver_id,
            target: (!self.grid_is_query).then(|| self.catalog.grid_table.clone()),
            column: self.cell_cursor.map_or(0, |cursor| cursor.column),
        };
        match result_copy::render_with(format, &context, &rows, &self.csv_options()) {
            Ok(copied) => {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.text));
                let noun = if selection.count() == 1 { "row" } else { "rows" };
                self.status = match copied.note {
                    Some(note) => format!("Copied {} {noun} ({note})", selection.count()),
                    None => format!("Copied {} {noun}", selection.count()),
                };
            }
            Err(message) => self.status = message,
        }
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

    pub(crate) fn rows_for_export(&mut self) -> Option<(Vec<Vec<Cell>>, u64, bool)> {
        let (mut rows, count) = if let Some(selection) = self.selection {
            if !selection.copyable() {
                self.status = selection.label();
                return None;
            }
            (self.selected_rows(selection), selection.count())
        } else {
            let rows = self.page_window();
            if rows.is_empty() {
                self.status = "No rows to export".into();
                return None;
            }
            let rows: Vec<Vec<Cell>> = rows
                .map(|idx| {
                    let source = self.source_row(idx);
                    let mut row = self.source.row(source);
                    for (col, cell) in row.iter_mut().enumerate() {
                        if let Some(edited) = self.cell_edit.edits.get(&(source, col)) {
                            *cell = edited.clone();
                        }
                    }
                    row
                })
                .collect();
            let count = rows.len() as u64;
            (rows, count)
        };
        if self.source.streamed().is_some() && rows.iter().any(|row| row.len() != self.source.columns().len()) {
            self.status = "Some rows are unavailable. Load their pages before exporting".into();
            return None;
        }
        let cut = self.export.limit.is_some_and(|limit| rows.len() > limit);
        if let Some(limit) = self.export.limit {
            rows.truncate(limit);
        }
        let count = if cut { rows.len() as u64 } else { count };
        Some((rows, count, cut))
    }

    pub(crate) fn export_selection_or_page(&mut self, cx: &mut Context<Self>) {
        let Some((rows, count, cut)) = self.rows_for_export() else {
            return;
        };
        let driver_id = self
            .live
            .as_ref()
            .map_or_else(|| "postgres".to_string(), |session| session.driver_id.clone());
        let columns = column_infos_for(self.source.columns());
        let context = CopyContext {
            columns: &columns,
            driver_id: &driver_id,
            target: (!self.grid_is_query).then(|| self.catalog.grid_table.clone()),
            column: self.cell_cursor.map_or(0, |cursor| cursor.column),
        };
        match result_copy::render_with(CopyFormat::Csv, &context, &rows, &self.csv_options()) {
            Ok(copied) => {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.text));
                let noun = bookie_gpui::messages::noun(count, "row", "rows");
                self.status = if cut {
                    format!(
                        "Exported the first {count} {noun} as CSV to clipboard (export limit reached, more rows were not exported)"
                    )
                } else {
                    format!("Exported {count} {noun} as CSV to clipboard")
                };
            }
            Err(message) => self.status = message,
        }
    }
}
