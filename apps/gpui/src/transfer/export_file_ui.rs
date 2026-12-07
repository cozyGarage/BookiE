use bookie_gpui::theme::Tokens as _;
use std::{ops::Range, path::PathBuf, sync::Arc};

use bookie_core::TableInfo;
use bookie_core::export::ExportError;
use bookie_core::export::{
    MongoShellTarget, ResultExport, ResultFormat, SqlTarget, offered_formats, write_mongo_shell_paged_file_no_replace,
    write_paged_file_no_replace,
};
use bookie_gpui::messages::plural;
use gpui_kit::base::TestTextExt as _;
use tokio_util::sync::CancellationToken;

use crate::connection_form::{field, labelled_row};
use crate::surfaces::{ButtonKind, button, segment, segmented, unavailable_button};
use crate::*;

const EXPORT_PAGE_ROWS: u64 = 128;

pub(crate) struct ExportFileState {
    pub open: bool,
    pub focus_input: bool,
    pub input: Option<Entity<TextInput>>,
    pub scope: ExportScope,
    pub format: ResultFormat,
    pub csv_delimiter: bookie_core::export::CsvDelimiter,
    pub csv_null: Option<Entity<TextInput>>,
    pub csv_header: bool,
    pub csv_safe_text: bool,
    pub csv_plain_numbers: bool,
    pub csv_restore_types: bool,
    pub mongo_collection: Option<Entity<TextInput>>,
    pub error: Option<String>,
    generation: u64,
    cancel: Option<CancellationToken>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ExportScope {
    Selected,
    #[default]
    CurrentPage,
    Loaded,
    Full,
}

impl Default for ExportFileState {
    fn default() -> Self {
        Self {
            open: false,
            focus_input: false,
            input: None,
            scope: ExportScope::default(),
            format: ResultFormat::Csv,
            csv_delimiter: bookie_core::export::CsvDelimiter::Comma,
            csv_null: None,
            csv_header: true,
            csv_safe_text: true,
            csv_plain_numbers: false,
            csv_restore_types: true,
            mongo_collection: None,
            error: None,
            generation: 0,
            cancel: None,
        }
    }
}

impl GridView {
    pub(crate) fn focus_export_file_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.export.file.focus_input) {
            return;
        }
        if let Some(input) = &self.export.file.input {
            window.focus(&input.read(cx).focus_handle(cx), cx);
        }
    }

    pub(crate) fn export_file_enabled(&self, cx: &App) -> bool {
        !self.export.file.open
            && self.export.file.cancel.is_none()
            && self.dataset_count(cx) > 0
            && self.status_shows_grid()
    }

    pub(crate) fn close_export_file_bar(&mut self) {
        if let Some(cancel) = self.export.file.cancel.as_ref() {
            cancel.cancel();
            self.status = "Canceling the export…".into();
        }
        self.export.file.open = false;
        self.export.file.error = None;
        self.export.file.focus_input = false;
        self.restore_grid_focus = true;
    }

    pub(crate) fn open_export_file_bar(&mut self, cx: &mut Context<Self>) {
        if !self.export_file_enabled(cx) {
            self.status = "Open a table or run a query to export it".into();
            cx.notify();
            return;
        }
        let input = self.export.file.input.get_or_insert_with(|| {
            let input = cx.new(|cx| TextInput::new("File name; selected format adds its extension", cx));
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Submit => this.write_export_file(cx),
                InputEvent::Cancel => {
                    this.close_export_file_bar();
                    cx.notify();
                }
                InputEvent::Changed => {}
            })
            .detach();
            input
        });
        input.update(cx, |input, cx| input.set_content("", cx));
        if self.export.file.csv_null.is_none() {
            self.export.file.csv_null =
                Some(cx.new(|cx| TextInput::new("Leave empty to write NULL as an empty cell", cx)));
        }
        let mongo_default = default_mongo_collection(self.grid_is_query, &self.catalog.grid_table.name);
        let mongo_collection = self
            .export
            .file
            .mongo_collection
            .get_or_insert_with(|| cx.new(|cx| TextInput::new("MongoDB destination collection", cx)));
        mongo_collection.update(cx, |input, cx| input.set_content(&mongo_default, cx));
        self.export.file.scope = if self.export_range(ExportScope::Selected, cx).is_some() {
            ExportScope::Selected
        } else if self.grid(cx).source.streamed().is_some() && self.export_range(ExportScope::Full, cx).is_some() {
            ExportScope::Full
        } else if self.export_range(ExportScope::CurrentPage, cx).is_some() {
            ExportScope::CurrentPage
        } else {
            ExportScope::Loaded
        };
        self.export.file.format = ResultFormat::Csv;
        self.export.file.open = true;
        self.export.file.focus_input = true;
        self.restore_grid_focus = false;
        cx.notify();
    }

    pub(crate) fn export_csv_options(&self, cx: &App) -> bookie_core::export::CsvOptions {
        let file = &self.export.file;
        let null_text = file
            .csv_null
            .as_ref()
            .map(|input| input.read(cx).content().to_string())
            .unwrap_or_default();
        bookie_core::export::CsvOptions {
            delimiter: file.csv_delimiter,
            header_row: file.csv_header,
            sanitize_formulas: file.csv_safe_text,
            spare_plain_numbers: file.csv_plain_numbers,
            null_to_empty: null_text.is_empty(),
            null_marker: (!null_text.is_empty()).then_some(null_text),
            preserve_sqlite_result_types: (file.csv_restore_types || !matches!(file.format, ResultFormat::Csv))
                && self.exporting_sqlite(),
            ..self.csv_options()
        }
    }

    fn exporting_sqlite(&self) -> bool {
        self.live.as_ref().is_some_and(|session| session.driver_id == "sqlite")
    }

    fn export_scope_options(&self, cx: &App) -> Vec<(ExportScope, String)> {
        let mut options = Vec::new();
        let partial = self.grid(cx).source.is_partial();
        if let Some(range) = self.export_range(ExportScope::Selected, cx) {
            options.push((
                ExportScope::Selected,
                row_scope_label("Selected rows", range_count(&range), partial, self.export.limit),
            ));
        }
        let page = self.export_range(ExportScope::CurrentPage, cx);
        if let Some(range) = &page {
            options.push((
                ExportScope::CurrentPage,
                row_scope_label("Current page", range_count(range), partial, self.export.limit),
            ));
        }
        let loaded = self.dataset_count(cx);
        let loaded_range = 0..loaded;
        let loaded_label = row_scope_label("Filtered / loaded rows", loaded, partial, self.export.limit);
        let full_available =
            full_result_available(self.grid_is_query, partial, self.grid(cx).source.snapshot_consistent());
        let same_as_full = full_available
            && matches!(self.grid(cx).mode, crate::Mode::All)
            && loaded == self.grid(cx).source.total()
            && self.export.file.scope != ExportScope::Loaded;
        if should_offer_loaded_scope(page.as_ref(), &loaded_range, same_as_full) {
            options.push((ExportScope::Loaded, loaded_label));
        }
        if (self.grid(cx).source.streamed().is_some() && full_available)
            || should_offer_full_scope(
                page.as_ref(),
                self.grid(cx).source.total(),
                full_available,
                matches!(self.grid(cx).mode, crate::Mode::All),
                self.grid(cx).local_order.is_some(),
            )
        {
            options.push((
                ExportScope::Full,
                row_scope_label("Full result", self.grid(cx).source.total(), false, self.export.limit),
            ));
        }
        options
    }

    pub(crate) fn write_export_file(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self
            .export
            .file
            .input
            .clone()
            .filter(|_| self.export.file.open && self.export.file.cancel.is_none())
        else {
            return;
        };
        self.export.file.error = None;
        let typed = input.read(cx).content().trim().to_string();
        let format = self.export.file.format;
        let Some((path, target)) = self.export_destination(&typed, format) else {
            self.show_export_file_error(self.status.clone(), cx);
            return;
        };
        let mongo_collection = if format == ResultFormat::MongoShell {
            let collection = self
                .export
                .file
                .mongo_collection
                .as_ref()
                .map(|input| input.read(cx).content().trim().to_string())
                .unwrap_or_default();
            if collection.is_empty() || collection.contains('\0') {
                self.show_export_file_error("Enter a valid MongoDB destination collection".into(), cx);
                return;
            }
            Some(collection)
        } else {
            None
        };
        let scope = self.export.file.scope;
        let Some(range) = self.export_range(scope, cx) else {
            self.show_export_file_error("That row scope is no longer available".into(), cx);
            return;
        };
        let full_count = range_count(&range);
        let count = self.export.limit.map_or(full_count, |limit| {
            full_count.min(u64::try_from(limit).unwrap_or(u64::MAX))
        });
        if count == 0 {
            self.show_export_file_error("No rows to export".into(), cx);
            return;
        }
        let formats = self.formats_for(count, target.is_some());
        if !formats.contains(&format) {
            self.show_export_file_error("That format is not available for this result and row count".into(), cx);
            return;
        }
        let Some(row_count) = usize::try_from(count).ok() else {
            self.show_export_file_error("The selected row count is too large to export".into(), cx);
            return;
        };
        let driver_id = self
            .live
            .as_ref()
            .map_or_else(|| "postgres".to_string(), |session| session.driver_id.clone());
        let csv = self.export_csv_options(cx);
        let saved_schema = (scope == ExportScope::Full)
            .then(|| {
                self.grid(cx)
                    .source
                    .streamed()?
                    .complete_spool()
                    .map(|(_, schema, _)| schema)
            })
            .flatten();
        let columns = if let Some(schema) = saved_schema {
            schema.to_vec()
        } else {
            match self.export_columns(format, target.as_ref(), csv.preserve_sqlite_result_types, cx) {
                Ok(columns) => columns,
                Err(message) => {
                    self.show_export_file_error(message.into(), cx);
                    return;
                }
            }
        };
        let source = self.grid(cx).source.clone();
        let partial = source.is_partial();
        let index_map = if scope == ExportScope::Full {
            None
        } else {
            self.grid(cx).local_order.clone().or_else(|| match &self.grid(cx).mode {
                Mode::All => None,
                Mode::Filtered { kept, .. } => Some(kept.clone()),
            })
        };
        let edits = self.cell_edit(cx).edits.clone();
        let cancel = CancellationToken::new();
        self.export.file.generation = self.export.file.generation.wrapping_add(1);
        let generation = self.export.file.generation;
        self.export.file.cancel = Some(cancel.clone());
        let cut = count < full_count;
        let end = range.start.saturating_add(count).min(range.end);
        self.status = if cut {
            format!("Writing the first {count} of {}…", plural(full_count, "row", "rows"))
        } else {
            format!("Writing {}…", plural(count, "row", "rows"))
        };
        let shown = path.display().to_string();
        cx.spawn(async move |this, cx| {
            let worker_cancel = cancel.clone();
            let saved = scope == ExportScope::Full && source.streamed().is_some();
            let write = move |run| {
                let sql = target.as_ref().map(|table| SqlTarget {
                    driver_id: &driver_id,
                    schema: table.schema.as_deref(),
                    table: &table.name,
                });
                let export = ResultExport { format, csv: &csv, sql };
                let mut next = range.start;
                let mut saved_pages = match (run, source.streamed()) {
                    (Some(run), Some(stream)) => {
                        Some(stream.saved_export_pages(run, worker_cancel.clone()).ok_or_else(|| {
                            "The saved result is incomplete and cannot be exported in full".to_owned()
                        })?)
                    }
                    _ => None,
                };
                write_export_pages(
                    &path,
                    &columns,
                    row_count,
                    &export,
                    mongo_collection.as_deref(),
                    || match saved_pages.as_mut() {
                        Some(fetch) => next_saved_export_page(fetch, &mut next, end),
                        None => next_export_page(&source, &index_map, &edits, &worker_cancel, &mut next, end),
                    },
                    || worker_cancel.is_cancelled(),
                )
                .map_err(|error| error.to_string())
            };
            let written = if saved {
                bookie_app_services::service_runtime::run(async move {
                    bookie_app_services::export_pages::export_with_async_pages(move |run| write(Some(run))).await
                })
                .await
                .and_then(|result| result)
            } else {
                cx.background_executor().spawn(async move { write(None) }).await
            };
            this.update(cx, |this, cx| {
                if this.export.file.generation != generation {
                    return;
                }
                this.export.file.cancel = None;
                match written {
                    Ok(()) => {
                        this.close_export_file_bar();
                        this.status = if cut {
                            format!(
                                "Wrote the first {count} of {} to {shown}",
                                plural(full_count, "row", "rows")
                            )
                        } else {
                            format!("Wrote {} to {shown}", plural(count, "row", "rows"))
                        };
                        if partial {
                            this.status.push_str(". The source result was partial");
                        }
                        this.push_notice(this.status.clone(), crate::notifications::NoticeKind::Success, cx);
                    }
                    Err(_) if cancel.is_cancelled() => this.status = "Canceled the export; no file was created".into(),
                    Err(message) => {
                        this.export.file.error = Some(message.clone());
                        this.report_failure("export", &message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_export_file_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.status = message.clone();
        self.export.file.error = Some(message);
        cx.notify();
    }

    fn export_range(&self, scope: ExportScope, cx: &App) -> Option<Range<u64>> {
        let selected = self.grid(cx).selection;
        let full_allowed = full_result_available(
            self.grid_is_query,
            self.grid(cx).source.is_partial(),
            self.grid(cx).source.snapshot_consistent(),
        );
        scope_range(
            scope,
            self.dataset_count(cx),
            self.grid(cx).source.total(),
            (!self.continuous).then(|| self.page_window(cx)),
            selected,
            full_allowed,
        )
    }

    fn export_columns(
        &self,
        format: ResultFormat,
        target: Option<&TableInfo>,
        preserve_sqlite_types: bool,
        cx: &App,
    ) -> Result<Vec<bookie_core::ColumnInfo>, &'static str> {
        if format == ResultFormat::Sql {
            return self.table_sql_columns(target.ok_or("SQL export requires a table")?, cx);
        }
        let mut columns = column_infos_for(self.grid(cx).source.columns());
        if copy_source_type_metadata(format, preserve_sqlite_types, self.grid_is_query) {
            for (column, meta) in columns.iter_mut().zip(self.grid(cx).source.columns()) {
                column.data_type.clone_from(&meta.data_type);
            }
        }
        Ok(columns)
    }

    fn export_destination(&mut self, typed: &str, format: ResultFormat) -> Option<(PathBuf, Option<TableInfo>)> {
        if typed.is_empty() {
            self.status = "Choose a file name".into();
            return None;
        }
        let mut path = bookie_core::user_path::expand_tilde(std::path::Path::new(typed));
        match path.extension().and_then(|extension| extension.to_str()) {
            None => {
                path.set_extension(format.extension());
            }
            Some(extension) if ResultFormat::from_extension(extension) == Some(format) => {}
            Some(_) => {
                self.status = format!("Choose a .{} file name for {}", format.extension(), format.label());
                return None;
            }
        }
        if path.exists() {
            self.status = "That file already exists; choose a new file name".into();
            return None;
        }
        Some((path, (!self.grid_is_query).then(|| self.catalog.grid_table.clone())))
    }

    pub(crate) fn formats_for(&self, rows: u64, has_table: bool) -> Vec<ResultFormat> {
        let driver_id = self
            .live
            .as_ref()
            .map_or("postgres", |session| session.driver_id.as_str());
        export_formats(driver_id, rows, has_table)
    }

    fn export_scope_row(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let scope_segments = self.export_scope_options(cx).into_iter().map(|(scope, label)| {
            segment(
                ("export-scope", scope as usize),
                label,
                scope == self.export.file.scope,
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.export.file.cancel.is_none() {
                    this.set_export_scope(scope, cx);
                    cx.notify();
                }
            }))
        });
        labelled_row(
            theme,
            "Rows",
            segmented(scope_segments, theme)
                .flex_shrink(1.0)
                .min_w_0()
                .flex_wrap()
                .h_auto(),
        )
        .debug_selector(|| "export-rows".into())
    }

    pub(crate) fn export_file_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let input = self.export.file.input.clone()?;
        if !self.export.file.open {
            return None;
        }
        use gpui_kit::component::menu::DropdownMenu as _;

        let format_owner = cx.entity().downgrade();
        let has_table = !self.grid_is_query;
        let formats = self.formats_for(self.export_count(self.export.file.scope, cx), has_table);
        let format_label = self.export.file.format.label();
        let source_label = if self.grid_is_query {
            "query result".to_string()
        } else {
            format!("table {}", self.table_name_for_display(&self.catalog.grid_table))
        };
        let title: gpui::SharedString = format!("Export {source_label}").into();
        let rows = self.export_count(self.export.file.scope, cx);
        let columns = self.grid(cx).source.columns().len();
        let info = format!(
            "{} {} · {}",
            thousands(rows),
            bookie_gpui::messages::noun(rows, "row", "rows"),
            plural(columns, "column", "columns")
        );
        let current = self.export.file.format;
        let options: Vec<(gpui::SharedString, bookie_core::export::ResultFormat)> =
            formats.iter().map(|format| (format.label().into(), *format)).collect();
        let format_menu = crate::surfaces::select_button(
            "export-format",
            Some(format_label),
            "Export file format",
            crate::surfaces::Bar::Compact,
            theme,
        )
        .dropdown_menu(move |menu, _, _| {
            let owner = format_owner.clone();
            crate::menus::select(menu, &options, Some(&current), move |format, _, cx| {
                let _ = owner.update(cx, |this, cx| {
                    if this.export.file.cancel.is_none() {
                        this.export.file.format = format;
                        cx.notify();
                    }
                });
            })
        });
        Some(
            div()
                .debug_selector(|| "export-form".into())
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .children(self.export.file.error.clone().map(|message| {
                    let message = self.privacy_text(&message, "Export error details hidden").to_owned();
                    div()
                        .debug_selector(|| "export-error".into())
                        .text_color(rgb(theme.destructive))
                        .child(message)
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            gpui_kit::component::label::Label::new(title)
                                .id("export-file-title")
                                .font_weight(gpui::FontWeight::SEMIBOLD),
                        )
                        .child(
                            div()
                                .debug_selector(|| "export-info".into())
                                .caption()
                                .muted_text(theme)
                                .child(info),
                        ),
                )
                .child(self.export_scope_row(theme, cx))
                .child(labelled_row(theme, "Format", format_menu).debug_selector(|| "export-format-row".into()))
                .children((self.export.file.format == ResultFormat::Csv).then(|| self.csv_export_rows(theme, cx)))
                .children(
                    self.export
                        .file
                        .mongo_collection
                        .as_ref()
                        .filter(|_| self.export.file.format == ResultFormat::MongoShell)
                        .map(|collection| {
                            let warning = "Runs in mongosh's current database. A failure may leave some documents already inserted. Inspect the collection before rerunning the script.";
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(field(theme, "Collection", collection))
                                .child(crate::surfaces::note(warning, theme).test_text(warning))
                        }),
                )
                .child(field(theme, "File", &input))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(if self.export.file.cancel.is_some() {
                            unavailable_button(
                                ButtonKind::Primary,
                                "write-export-file",
                                "Writing…",
                                "The export file is being written",
                                theme,
                            )
                        } else {
                            button(ButtonKind::Primary, "write-export-file", "Export", theme)
                                .on_click(cx.listener(|this, _, _, cx| this.write_export_file(cx)))
                        })
                        .child(
                            button(ButtonKind::Ghost, "cancel-export-file", "Cancel", theme).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.close_export_file_bar();
                                    cx.notify();
                                },
                            )),
                        ),
                ),
        )
    }

    fn csv_export_rows(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        use bookie_core::export::CsvDelimiter;
        let file = &self.export.file;
        let custom = self
            .export
            .csv_delimiter
            .as_ref()
            .map(|delimiter| delimiter.as_str().to_string());
        let custom_active = custom.is_some();
        let separators: Vec<_> = CsvDelimiter::ALL
            .into_iter()
            .map(|delimiter| {
                let label = match delimiter {
                    CsvDelimiter::Comma => "Comma",
                    CsvDelimiter::Semicolon => "Semicolon",
                    CsvDelimiter::Tab => "Tab",
                    CsvDelimiter::Pipe => "Pipe",
                };
                segment(
                    ("csv-separator", delimiter as usize),
                    label,
                    !custom_active && file.csv_delimiter == delimiter,
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.export.file.csv_delimiter = delimiter;
                    if this.export.csv_delimiter.is_some() {
                        this.set_csv_delimiter_to(None);
                    }
                    cx.notify();
                }))
            })
            .collect();
        let custom_segment =
            custom.map(|text| segment("csv-separator-custom", format!("Custom “{text}”"), true, theme));
        let header = [(true, "Include"), (false, "Leave out")].map(|(on, label)| {
            segment(("csv-header", usize::from(on)), label, file.csv_header == on, theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.export.file.csv_header = on;
                    cx.notify();
                },
            ))
        });
        let is_sqlite = self.exporting_sqlite();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                labelled_row(
                    theme,
                    "Separator",
                    segmented(separators.into_iter().chain(custom_segment), theme)
                        .flex_wrap()
                        .h_auto(),
                )
                .debug_selector(|| "csv-separator".into()),
            )
            .children(
                file.csv_null
                    .as_ref()
                    .map(|input| field(theme, "NULL as", input).debug_selector(|| "csv-null".into())),
            )
            .child(labelled_row(theme, "Column names", segmented(header, theme)).debug_selector(|| "csv-header".into()))
            .child(
                labelled_row(
                    theme,
                    "Safe for spreadsheets",
                    crate::surfaces::switch(
                        "csv-safe-text-switch",
                        "Safe for spreadsheets",
                        file.csv_safe_text,
                        cx,
                        |this, on| {
                            this.export.file.csv_safe_text = on;
                        },
                    ),
                )
                .debug_selector(|| "csv-safe-text".into()),
            )
            .child(
                labelled_row(
                    theme,
                    "Plain numbers",
                    crate::surfaces::switch(
                        "csv-plain-numbers-switch",
                        "Plain numbers",
                        file.csv_plain_numbers,
                        cx,
                        |this, on| {
                            this.export.file.csv_plain_numbers = on;
                        },
                    ),
                )
                .debug_selector(|| "csv-plain-numbers".into()),
            )
            .children(is_sqlite.then(|| {
                labelled_row(
                    theme,
                    "Restore types on import",
                    crate::surfaces::switch(
                        "csv-restore-types-switch",
                        "Restore types on import",
                        file.csv_restore_types,
                        cx,
                        |this, on| {
                            this.export.file.csv_restore_types = on;
                        },
                    ),
                )
                .debug_selector(|| "csv-restore-types".into())
            }))
            .when(is_sqlite && !file.csv_restore_types, |options| {
                options.child(crate::surfaces::note(
                    "Plain values may import with different types or text. Keep type tags for a BookiE round trip.",
                    theme,
                ))
            })
    }

    fn export_count(&self, scope: ExportScope, cx: &App) -> u64 {
        let count = self.export_range(scope, cx).map_or(0, |range| range_count(&range));
        self.export
            .limit
            .map_or(count, |limit| count.min(u64::try_from(limit).unwrap_or(u64::MAX)))
    }

    fn set_export_scope(&mut self, scope: ExportScope, cx: &App) {
        self.export.file.scope = scope;
        let formats = self.formats_for(self.export_count(scope, cx), !self.grid_is_query);
        if !formats.contains(&self.export.file.format) {
            self.export.file.format = formats.first().copied().unwrap_or(ResultFormat::Csv);
        }
    }
}

fn full_result_available(is_query: bool, partial: bool, snapshot_consistent: bool) -> bool {
    !partial && (is_query || snapshot_consistent)
}

fn default_mongo_collection(is_query: bool, browsed_collection: &str) -> String {
    if is_query {
        String::new()
    } else {
        browsed_collection.to_owned()
    }
}

fn copy_source_type_metadata(format: ResultFormat, preserve_sqlite_types: bool, is_query: bool) -> bool {
    format == ResultFormat::MongoShell || (preserve_sqlite_types && !is_query)
}

fn write_export_pages(
    path: &std::path::Path,
    columns: &[bookie_core::ColumnInfo],
    row_count: usize,
    export: &ResultExport<'_>,
    mongo_collection: Option<&str>,
    next_page: impl FnMut() -> Result<Option<bookie_core::export::RowPage>, ExportError>,
    cancelled: impl Fn() -> bool,
) -> Result<(), ExportError> {
    match (export.format, mongo_collection) {
        (ResultFormat::MongoShell, Some(collection)) => write_mongo_shell_paged_file_no_replace(
            path,
            columns,
            &MongoShellTarget { collection },
            next_page,
            cancelled,
            |_| {},
        ),
        (ResultFormat::MongoShell, None) => Err(ExportError::MissingMongoTarget),
        _ => write_paged_file_no_replace(path, columns, row_count, export, next_page, cancelled, |_| {}),
    }
}

fn range_count(range: &Range<u64>) -> u64 {
    range.end.saturating_sub(range.start)
}

fn row_scope_label(label: &str, count: u64, partial: bool, limit: Option<usize>) -> String {
    let capped = limit
        .map(|limit| count.min(u64::try_from(limit).unwrap_or(u64::MAX)))
        .unwrap_or(count);
    let count_label = if capped < count {
        format!("first {} of {} rows", thousands(capped), thousands(count))
    } else if count == 1 {
        "1 row".to_string()
    } else {
        format!("{} rows", thousands(count))
    };
    format!(
        "{label} ({count_label}{})",
        if partial { "; more may exist" } else { "" }
    )
}

fn should_offer_loaded_scope(current_page: Option<&Range<u64>>, loaded: &Range<u64>, same_as_full: bool) -> bool {
    !same_as_full && current_page.is_none_or(|page| page != loaded)
}

fn should_offer_full_scope(
    current_page: Option<&Range<u64>>,
    source_total: u64,
    full_available: bool,
    all_rows: bool,
    has_local_order: bool,
) -> bool {
    let current_page_is_full_result =
        all_rows && !has_local_order && current_page.is_some_and(|page| page.start == 0 && page.end == source_total);
    full_available && !current_page_is_full_result
}

fn export_formats(driver_id: &str, rows: u64, has_table: bool) -> Vec<ResultFormat> {
    offered_formats(
        driver_id,
        usize::try_from(rows).is_ok_and(|rows| rows <= bookie_core::export::MAX_WORKBOOK_ROWS),
    )
    .into_iter()
    .filter(|format| has_table || *format != ResultFormat::Sql)
    .collect()
}

fn scope_range(
    scope: ExportScope,
    dataset_count: u64,
    source_count: u64,
    page: Option<Range<u64>>,
    selection: Option<crate::Selection>,
    full_allowed: bool,
) -> Option<Range<u64>> {
    match scope {
        ExportScope::Selected => selection.and_then(|selection| {
            (selection.last() < dataset_count).then(|| selection.first()..selection.last().saturating_add(1))
        }),
        ExportScope::CurrentPage => page.filter(|range| !range.is_empty()),
        ExportScope::Loaded => Some(0..dataset_count),
        ExportScope::Full if full_allowed => Some(0..source_count),
        ExportScope::Full => None,
    }
}

fn mapped_source_row(index: u64, map: &Option<Arc<Vec<u32>>>) -> Option<u64> {
    match map {
        Some(map) => usize::try_from(index)
            .ok()
            .and_then(|index| map.get(index))
            .map(|source| u64::from(*source)),
        None => Some(index),
    }
}

fn next_saved_export_page(
    fetch: &mut impl FnMut() -> Result<Option<bookie_core::export::RowPage>, ExportError>,
    next: &mut u64,
    end: u64,
) -> Result<Option<bookie_core::export::RowPage>, ExportError> {
    if *next >= end {
        return Ok(None);
    }
    loop {
        let Some(mut rows) = fetch()? else {
            return Err(ExportError::Source(
                "The saved result ended before the requested row count".into(),
            ));
        };
        if rows.is_empty() {
            continue;
        }
        let count = rows.len().min(usize::try_from(end - *next).unwrap_or(usize::MAX));
        rows.truncate(count);
        *next += count as u64;
        return Ok(Some(rows));
    }
}

fn next_export_page(
    source: &bookie_gpui::source::Source,
    map: &Option<Arc<Vec<u32>>>,
    edits: &crate::grid_edit::Edits,
    cancellation: &CancellationToken,
    next: &mut u64,
    end: u64,
) -> Result<Option<bookie_core::export::RowPage>, ExportError> {
    if *next >= end {
        return Ok(None);
    }
    let page_end = next.saturating_add(EXPORT_PAGE_ROWS).min(end);
    let rows = (*next..page_end)
        .map(|index| {
            if cancellation.is_cancelled() {
                return Err(ExportError::Cancelled);
            }
            let source_row = mapped_source_row(index, map)
                .ok_or_else(|| ExportError::Source("the filtered row range changed during export".into()))?;
            if source_row >= source.total() {
                return Err(ExportError::Source(
                    "a selected row is no longer available for export".into(),
                ));
            }
            let mut row = source
                .available_row(source_row)
                .ok_or_else(|| {
                    ExportError::Source("A selected result page is unavailable; load it before exporting".into())
                })?
                .into_owned();
            for (column, value) in row.iter_mut().enumerate() {
                if let Some(edited) = edits.get(&(source_row, column)) {
                    *value = edited.clone();
                }
            }
            Ok(row)
        })
        .collect::<Result<_, ExportError>>()?;
    *next = page_end;
    Ok(Some(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_export_preserves_exact_values_and_stops_at_the_requested_limit() {
        let row = vec![Cell::Text("0007".into())];
        let mut pages = [vec![], vec![row.clone(), vec![Cell::Null]]].into_iter();
        let mut fetch = || Ok(pages.next());
        let mut next = 0;
        assert_eq!(
            next_saved_export_page(&mut fetch, &mut next, 1).unwrap(),
            Some(vec![row])
        );
        assert_eq!(next_saved_export_page(&mut fetch, &mut next, 1).unwrap(), None);
        assert!(next_saved_export_page(&mut fetch, &mut next, 2).is_err());
    }

    #[test]
    fn current_page_and_selection_have_distinct_ranges() {
        let selection = Some(crate::Selection { anchor: 3, focus: 5 });
        assert_eq!(
            scope_range(ExportScope::CurrentPage, 30, 30, Some(20..30), selection, true),
            Some(20..30)
        );
        assert_eq!(
            scope_range(ExportScope::Selected, 30, 30, Some(20..30), selection, true),
            Some(3..6)
        );
        assert_eq!(scope_range(ExportScope::Selected, 5, 30, None, selection, true), None);
        assert_eq!(
            scope_range(ExportScope::CurrentPage, 0, 0, Some(0..0), None, true),
            None
        );
        assert_eq!(scope_range(ExportScope::CurrentPage, 30, 30, None, None, true), None);
    }

    #[gpui::test]
    fn current_page_export_and_copy_use_the_visible_append_window(cx: &mut gpui::TestAppContext) {
        let (view, cx) = crate::ui_tests::open(cx);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.continuous = false;
                view.update_grid(cx, |grid| grid.selection = None);
                let total = view.dataset_count(cx);
                view.update_grid(cx, |grid| grid.pager = Pager::new(total).resized(2));
                view.update_grid(cx, |grid| grid.pager.append = true);
                view.update_grid(cx, |grid| grid.pager.next());

                assert_eq!(view.window(cx), 0..4);
                assert_eq!(view.export_range(ExportScope::CurrentPage, cx), Some(view.window(cx)));
                let (copied, count, _) = view.rows_for_export(cx).expect("visible rows are copyable");
                assert_eq!((copied.len(), count), (4, 4));
            });
        });
    }

    #[test]
    fn filtered_loaded_rows_use_dataset_indices_and_report_capped_results_as_partial() {
        let mapping = Some(Arc::new(vec![4, 8, 12]));
        let rows = (0..3)
            .map(|index| mapped_source_row(index, &mapping))
            .collect::<Vec<_>>();
        assert_eq!(rows, vec![Some(4), Some(8), Some(12)]);
        assert_eq!(mapped_source_row(3, &mapping), None);
        assert_eq!(scope_range(ExportScope::Loaded, 3, 20, None, None, false), Some(0..3));
        assert_eq!(
            row_scope_label("Filtered / loaded rows", 3, true, Some(2)),
            "Filtered / loaded rows (first 2 of 3 rows; more may exist)"
        );
        assert!(!full_result_available(true, true, true));
    }

    #[gpui::test]
    fn one_page_of_a_capped_result_keeps_its_export_warning(cx: &mut gpui::TestAppContext) {
        use bookie_gpui::live::{LiveTable, Origin};
        use bookie_gpui::source::ResultSource;

        let orders = crate::ui_tests::test_kit::orders();
        let table = TableInfo {
            schema: None,
            name: "orders".into(),
        };
        let source = Arc::new(LiveTable::load(&Origin::File(orders.to_path_buf()), &table, 1).unwrap());
        assert!(source.is_partial());
        cx.update(crate::text_input::bind_keys);
        let (view, cx) =
            cx.add_window_view(|window, cx| GridView::with_source(source, std::time::Instant::now(), window, cx));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.continuous = false;
                view.update_grid(cx, |grid| {
                    grid.selection = Some(crate::Selection { anchor: 0, focus: 0 })
                });
                assert_eq!(
                    view.export_scope_options(cx)
                        .into_iter()
                        .map(|(_, label)| label)
                        .collect::<Vec<_>>(),
                    [
                        "Selected rows (1 row; more may exist)",
                        "Current page (1 row; more may exist)"
                    ]
                );
                view.open_export_file_bar(cx);
            });
        });
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("partial.csv");
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.export.file.scope = ExportScope::CurrentPage;
                view.export.file.format = ResultFormat::Csv;
                let input = view.export.file.input.clone().unwrap();
                input.update(cx, |input, cx| input.set_content(&path.to_string_lossy(), cx));
                view.write_export_file(cx);
            });
        });
        crate::ui_tests::test_kit::until(&view, cx, "partial CSV export", |view| !view.export.file.open);
        assert!(path.is_file());
        view.read_with(cx, |view, _| {
            assert!(view.status.contains("source result was partial"), "{}", view.status);
        });
    }

    #[test]
    fn loaded_scope_is_omitted_when_it_matches_the_current_page() {
        let one_page = 0..250;
        let loaded = 0..250;
        assert!(!should_offer_loaded_scope(Some(&one_page), &loaded, false));

        let first_page = 0..250;
        let loaded_multiple_pages = 0..600;
        assert!(should_offer_loaded_scope(
            Some(&first_page),
            &loaded_multiple_pages,
            false
        ));
        assert!(!should_offer_loaded_scope(
            Some(&first_page),
            &loaded_multiple_pages,
            true
        ));
    }

    #[test]
    fn full_scope_is_omitted_when_an_unsorted_single_page_already_covers_it() {
        let one_page = 0..250;
        assert!(!should_offer_full_scope(Some(&one_page), 250, true, true, false));
        assert!(should_offer_full_scope(Some(&one_page), 1_000, true, true, false));
        assert!(should_offer_full_scope(Some(&one_page), 250, true, false, false));
        assert!(should_offer_full_scope(Some(&one_page), 250, true, true, true));
        assert!(should_offer_full_scope(None, 250, true, true, false));
    }

    #[test]
    fn full_table_export_requires_a_complete_snapshot() {
        assert!(full_result_available(true, false, false));
        assert!(!full_result_available(false, false, false));
        assert!(full_result_available(false, false, true));
        assert!(!full_result_available(false, true, true));
    }

    #[test]
    fn formats_follow_source_and_workbook_limits() {
        let query = export_formats("postgres", 3, false);
        assert!(!query.contains(&ResultFormat::Sql));
        assert!(query.contains(&ResultFormat::Xlsx));
        let table = export_formats("postgres", 3, true);
        assert!(table.contains(&ResultFormat::Sql));
        assert!(
            !export_formats("postgres", bookie_core::export::MAX_WORKBOOK_ROWS as u64 + 1, true)
                .contains(&ResultFormat::Xlsx)
        );
        let mongodb_query = export_formats("mongodb", 3, false);
        assert!(mongodb_query.contains(&ResultFormat::MongoShell));
        assert!(!mongodb_query.contains(&ResultFormat::Sql));
        assert!(!export_formats("postgres", 3, true).contains(&ResultFormat::MongoShell));
    }

    #[test]
    fn mongo_shell_destination_defaults_only_for_a_browsed_collection() {
        assert_eq!(default_mongo_collection(false, "people"), "people");
        assert!(default_mongo_collection(true, "people").is_empty());
    }

    #[test]
    fn mongo_shell_export_keeps_source_type_metadata_for_queries_and_browses() {
        assert!(copy_source_type_metadata(ResultFormat::MongoShell, false, true));
        assert!(copy_source_type_metadata(ResultFormat::MongoShell, false, false));
        assert!(copy_source_type_metadata(ResultFormat::Csv, true, false));
        assert!(!copy_source_type_metadata(ResultFormat::Csv, true, true));
    }

    #[test]
    fn mongo_shell_page_export_requires_a_target_and_writes_through_the_specialized_writer() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.js");
        let columns = [bookie_core::ColumnInfo {
            name: "value".into(),
            data_type: "int".into(),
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
        }];
        let csv = bookie_core::export::CsvOptions::default();
        let export = ResultExport {
            format: ResultFormat::MongoShell,
            csv: &csv,
            sql: None,
        };
        let error = write_export_pages(&path, &columns, 1, &export, None, || Ok(None), || false).unwrap_err();
        assert!(matches!(error, ExportError::MissingMongoTarget));
        assert!(!path.exists());

        let mut pages = [vec![vec![bookie_core::Value::Int(7)]]].into_iter();
        write_export_pages(
            &path,
            &columns,
            1,
            &export,
            Some("items"),
            || Ok(pages.next()),
            || false,
        )
        .unwrap();
        let script = std::fs::read_to_string(path).unwrap();
        assert!(script.contains("db.getCollection(\"items\").insertMany(EJSON.parse("));
        assert!(script.contains("$numberInt"));
    }

    #[test]
    fn export_rejects_a_stale_filtered_row() {
        let source: bookie_gpui::source::Source = Arc::new(bookie_gpui::source::Synthetic::new(2));
        let map = Some(Arc::new(vec![2]));
        let mut next = 0;
        let result = next_export_page(
            &source,
            &map,
            &Default::default(),
            &CancellationToken::new(),
            &mut next,
            1,
        );
        assert!(matches!(result, Err(ExportError::Source(_))));
        assert_eq!(next, 0);

        let directory = std::env::temp_dir().join(format!("bookie-gpui-stale-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("out.csv");
        let columns = bookie_gpui::core_bridge::column_infos_for(source.columns());
        let csv = bookie_core::export::CsvOptions::default();
        let export = bookie_core::export::ResultExport {
            format: ResultFormat::Csv,
            csv: &csv,
            sql: None,
        };
        let result = bookie_core::export::write_paged_file_no_replace(
            &path,
            &columns,
            1,
            &export,
            || {
                next_export_page(
                    &source,
                    &map,
                    &Default::default(),
                    &CancellationToken::new(),
                    &mut next,
                    1,
                )
            },
            || false,
            |_| {},
        );
        assert!(matches!(result, Err(ExportError::Source(_))));
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 0);
        std::fs::remove_dir(&directory).unwrap();
    }

    #[test]
    fn streaming_export_preserves_typed_json_and_cancellation_publishes_nothing() {
        use bookie_core::export::{CsvOptions, ResultExport, write_paged_file_no_replace};
        use bookie_gpui::source::{Source, Synthetic};

        let source: Source = Arc::new(Synthetic::new(12));
        let columns = bookie_gpui::core_bridge::column_infos_for(source.columns());
        let directory = std::env::temp_dir().join(format!("bookie-gpui-export-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).expect("create temporary export directory");
        let path = directory.join("typed.jsonl");
        let csv = CsvOptions::default();
        let export = ResultExport {
            format: ResultFormat::JsonLines,
            csv: &csv,
            sql: None,
        };
        let mut next = 0;
        write_paged_file_no_replace(
            &path,
            &columns,
            3,
            &export,
            || {
                next_export_page(
                    &source,
                    &None,
                    &Default::default(),
                    &CancellationToken::new(),
                    &mut next,
                    3,
                )
            },
            || false,
            |_| {},
        )
        .expect("write typed JSON lines");
        let first = std::fs::read_to_string(&path)
            .expect("read exported values")
            .lines()
            .next()
            .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .expect("parse exported JSON line");
        assert!(first["value"].is_number());
        assert!(first["typed"].is_number());

        let cancelled_path = directory.join("cancelled.jsonl");
        let cancellation = CancellationToken::new();
        let cancel_after_first_row = cancellation.clone();
        let mut next = 0;
        let result = write_paged_file_no_replace(
            &cancelled_path,
            &columns,
            3,
            &export,
            || next_export_page(&source, &None, &Default::default(), &cancellation, &mut next, 3),
            || cancellation.is_cancelled(),
            |rows| {
                if rows == 1 {
                    cancel_after_first_row.cancel();
                }
            },
        );
        assert!(result.is_err());
        assert!(!cancelled_path.exists());
        std::fs::remove_dir_all(&directory).expect("remove temporary export directory");
    }
}
