use bookie_gpui::theme::Tokens as _;
use std::path::PathBuf;

use crate::connection_form::{field, labelled_row};
use crate::save_ui::{ReviewLabels, SaveRequest};
use crate::surfaces::{ButtonKind, button, segment, segmented};
use crate::*;

pub(crate) const IMPORT_ROW_CAP: usize = 1_000;

#[derive(Default)]
pub(crate) struct ImportState {
    pub open: bool,
    pub focus_input: bool,
    pub input: Option<Entity<TextInput>>,
    pub delimiter: Option<bookie_core::export::CsvDelimiter>,
    pub null_input: Option<Entity<TextInput>>,
    pub encoding: Option<bookie_core::import::CsvImportEncoding>,
    pub quote: Option<bookie_core::import::CsvImportQuote>,
    pub has_header: Option<bool>,
    pub error: Option<String>,
}

impl GridView {
    pub(crate) fn focus_import_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.import.focus_input) {
            return;
        }
        if let Some(input) = &self.import.input {
            window.focus(&input.read(cx).focus_handle(cx), cx);
        }
    }

    pub(crate) fn form_open(&self) -> bool {
        self.insert.open || self.import.open || self.structure.open
    }

    pub(crate) fn import_data_model(&self) -> Option<bookie_core::DataModel> {
        self.live.as_ref().and_then(|live| {
            drivers_registry::default_registry()
                .get(&live.driver_id)
                .map(|driver| driver.capabilities().data_model)
        })
    }

    pub(crate) fn driver_imports_rows(&self) -> bool {
        self.live.is_none()
            || matches!(
                self.import_data_model(),
                Some(
                    bookie_core::DataModel::Relational
                        | bookie_core::DataModel::KeyValue
                        | bookie_core::DataModel::Document
                )
            )
    }

    fn import_session(&mut self, cx: &mut App) -> Option<std::sync::Arc<bookie_gpui::live::LiveSession>> {
        if self.import_data_model() == Some(bookie_core::DataModel::Relational) {
            if !self
                .grid(cx)
                .source
                .operation_not_denied(bookie_gpui::source::WriteOperation::Insert)
            {
                self.status = "The current database role is not permitted to import rows into this table".into();
                return None;
            }
            return self.save_session(cx);
        }
        if self.transaction_open() {
            self.status = crate::save_ui::TRANSACTION_BLOCKS_SAVE.into();
            return None;
        }
        if self.save.in_flight() {
            self.status = "A save is already running or waiting for your review".into();
            return None;
        }
        let live = self.live.clone().filter(|live| live.writable.is_some());
        if live.is_none() {
            self.status = "Import needs a writable saved connection".into();
        }
        live
    }

    pub(crate) fn open_import_bar(&mut self, cx: &mut Context<Self>) {
        if !self.driver_imports_rows() {
            self.status = "Import is not available for this database type".into();
            cx.notify();
            return;
        }
        if self.grid(cx).compare.is_some() {
            self.status = "Leave compare mode before importing".into();
            return;
        }
        if !self.cell_edit(cx).edits.is_empty() {
            self.status = "Save or discard the pending edits before importing".into();
            return;
        }
        if self.form_open() || self.insert.loading {
            return;
        }
        if self.import_session(cx).is_none() {
            return;
        }
        let input = self.import.input.get_or_insert_with(|| {
            let input = cx.new(|cx| TextInput::new("Path of a data file", cx));
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Submit => this.review_import(cx),
                InputEvent::Cancel => this.cancel_import_bar(cx),
                InputEvent::Changed => {}
            })
            .detach();
            input
        });
        input.update(cx, |input, cx| input.set_content("", cx));
        if self.import.null_input.is_none() {
            self.import.null_input = Some(cx.new(|cx| TextInput::new("Optional text marker to import as NULL", cx)));
        }
        self.import.encoding = None;
        self.import.quote = None;
        self.import.has_header = None;
        self.import.open = true;
        self.import.focus_input = true;
        self.restore_grid_focus = false;
        self.status = "Type the path of the file to import, then review it".into();
        cx.notify();
    }

    pub(crate) fn close_import_bar(&mut self) {
        self.import.open = false;
        self.import.error = None;
        self.import.focus_input = false;
        self.restore_grid_focus = true;
    }

    pub(crate) fn cancel_import_bar(&mut self, cx: &mut Context<Self>) {
        self.close_import_bar();
        self.status = "Canceled the import".into();
        cx.notify();
    }

    pub(crate) fn review_import(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.import.input.clone().filter(|_| self.import.open) else {
            return;
        };
        let text = input.read(cx).content().trim().to_string();
        self.import.error = None;
        if text.is_empty() {
            self.status = "Type the path of the file to import".into();
            self.import.error = Some(self.status.clone());
            cx.notify();
            return;
        }
        let Some(live) = self.import_session(cx) else {
            return;
        };
        let labels = ReviewLabels {
            title: format!("Import {{rows}} into {}?", self.catalog.grid_table.name),
            done: "Imported {rows}".into(),
            cancelled: "Canceled the import; no rows were imported",
            review: "Review the import, then import or cancel".into(),
            confirm: "Import",
            destructive: false,
            note: Some(
                "Review the target, field mapping, values and conflict behavior before confirming. Relational imports \
                 run in one transaction; Redis and MongoDB may retain earlier writes if a later row fails.",
            ),
            reconnect: None,
        };
        let choices = self.import_choices(cx);
        self.prepare(live, SaveRequest::Import(PathBuf::from(text), choices), labels, cx);
    }

    pub(crate) fn import_choices(&self, cx: &App) -> bookie_app_services::csv_import_plan::ImportChoices {
        bookie_app_services::csv_import_plan::ImportChoices {
            delimiter: self.import.delimiter,
            null_marker: (self.import_data_model() == Some(bookie_core::DataModel::KeyValue))
                .then_some(String::new())
                .or_else(|| {
                    self.import
                        .null_input
                        .as_ref()
                        .map(|input| input.read(cx).content().to_string())
                })
                .unwrap_or_default(),
            encoding: self.import.encoding,
            quote: self.import.quote,
            has_header: self.import.has_header,
        }
    }

    fn browse_import_file(
        &self,
        input: &Entity<TextInput>,
        extensions: &'static [&'static str],
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> crate::surfaces::Button {
        let input = input.clone();
        button(ButtonKind::Ghost, "browse-import-file", "Browse…", theme).on_click(cx.listener(move |_, _, _, cx| {
            crate::transfer::path_picker::browse_into(
                input.clone(),
                crate::transfer::path_picker::PathPick::OpenFile {
                    label: "Data files",
                    extensions,
                },
                cx,
            );
        }))
    }

    pub(crate) fn import_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        use bookie_core::export::CsvDelimiter;
        let input = self.import.input.clone()?;
        if !self.import.open || self.save.in_flight() {
            return None;
        }
        let relational = self.import_data_model() == Some(bookie_core::DataModel::Relational);
        let (file_description, extensions): (_, &'static [&'static str]) = if relational {
            (
                "CSV or Excel (.xlsx). Fields are matched to columns by name; you review the rows before anything is written.",
                &["csv", "tsv", "txt", "xlsx"],
            )
        } else {
            (
                "Delimited text (.csv, .tsv, .txt). Review the keys and values or document fields before importing.",
                &["csv", "tsv", "txt"],
            )
        };
        let choices = [
            (None, "Auto-detect"),
            (Some(CsvDelimiter::Comma), "Comma"),
            (Some(CsvDelimiter::Semicolon), "Semicolon"),
            (Some(CsvDelimiter::Tab), "Tab"),
            (Some(CsvDelimiter::Pipe), "Pipe"),
        ];
        let separators: Vec<_> = choices
            .into_iter()
            .enumerate()
            .map(|(index, (delimiter, label))| {
                segment(
                    ("import-separator", index),
                    label,
                    self.import.delimiter == delimiter,
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.import.delimiter = delimiter;
                    cx.notify();
                }))
            })
            .collect();
        let encodings: Vec<_> = std::iter::once((None, "Auto"))
            .chain(
                bookie_core::import::CsvImportEncoding::ALL
                    .into_iter()
                    .map(|encoding| (Some(encoding), encoding_label(encoding))),
            )
            .enumerate()
            .map(|(index, (encoding, label))| {
                segment(
                    ("import-encoding", index),
                    label,
                    self.import.encoding == encoding,
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.import.encoding = encoding;
                    cx.notify();
                }))
            })
            .collect();
        let quotes: Vec<_> = std::iter::once((None, "Auto"))
            .chain(
                bookie_core::import::CsvImportQuote::ALL
                    .into_iter()
                    .map(|quote| (Some(quote), quote_label(quote))),
            )
            .enumerate()
            .map(|(index, (quote, label))| {
                segment(("import-quote", index), label, self.import.quote == quote, theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.import.quote = quote;
                        cx.notify();
                    },
                ))
            })
            .collect();
        let first_row: Vec<_> = [(None, "Auto"), (Some(true), "Names"), (Some(false), "Data")]
            .into_iter()
            .enumerate()
            .map(|(index, (header, label))| {
                segment(("import-header", index), label, self.import.has_header == header, theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.import.has_header = header;
                        cx.notify();
                    },
                ))
            })
            .collect();
        Some(
            div()
                .debug_selector(|| "import-form".into())
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .children(self.import.error.clone().map(|message| {
                    let message = self.privacy_text(&message, "Import error details hidden").to_owned();
                    div()
                        .debug_selector(|| "import-error".into())
                        .text_color(rgb(theme.destructive))
                        .child(message)
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(format!("Import a file into {}", self.catalog.grid_table.name)),
                        )
                        .child(div().caption().muted_text(theme).child(file_description)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(field(theme, "File", &input)))
                        .child(self.browse_import_file(&input, extensions, theme, cx)),
                )
                .when(!spreadsheet_path(input.read(cx).content()), |form| {
                    form.child(
                        labelled_row(theme, "Separator", segmented(separators, theme).flex_wrap().h_auto())
                            .debug_selector(|| "import-separator".into()),
                    )
                })
                .when(!spreadsheet_path(input.read(cx).content()), |form| {
                    form.child(
                        labelled_row(theme, "Encoding", segmented(encodings, theme).flex_wrap().h_auto())
                            .debug_selector(|| "import-encoding".into()),
                    )
                    .child(
                        labelled_row(theme, "Quote", segmented(quotes, theme).flex_wrap().h_auto())
                            .debug_selector(|| "import-quote".into()),
                    )
                    .child(
                        labelled_row(theme, "First row", segmented(first_row, theme))
                            .debug_selector(|| "import-header".into()),
                    )
                })
                .children(
                    self.import
                        .null_input
                        .as_ref()
                        .filter(|_| self.import_data_model() != Some(bookie_core::DataModel::KeyValue))
                        .map(|null| field(theme, "NULL as", null).debug_selector(|| "import-null".into())),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            button(ButtonKind::Primary, "review-import", "Review", theme)
                                .on_click(cx.listener(|this, _, _, cx| this.review_import(cx))),
                        )
                        .child(
                            button(ButtonKind::Ghost, "cancel-import", "Cancel", theme)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_import_bar(cx))),
                        ),
                ),
        )
    }
}

fn encoding_label(encoding: bookie_core::import::CsvImportEncoding) -> &'static str {
    use bookie_core::import::CsvImportEncoding::*;
    match encoding {
        Utf8 => "UTF-8",
        Windows1252 => "Windows-1252",
        Utf16Le => "UTF-16 LE",
        Utf16Be => "UTF-16 BE",
    }
}

fn quote_label(quote: bookie_core::import::CsvImportQuote) -> &'static str {
    use bookie_core::import::CsvImportQuote::*;
    match quote {
        Double => "Double",
        Single => "Single",
        None => "None",
    }
}

fn spreadsheet_path(path: &str) -> bool {
    std::path::Path::new(path.trim())
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("xlsx") || extension.eq_ignore_ascii_case("xls"))
}
