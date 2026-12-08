use bookie_gpui::detail::{Detail, detail_of};
use bookie_gpui::theme::Tokens as _;
use bookie_gpui::theme::{Theme, size};
use gpui::{Div, Stateful, StyledImage as _, div, prelude::*, px, relative, rgb};
use gpui_kit::component::checkbox::Checkbox;

use crate::GridView;
use crate::surfaces::{ListState, list_state, section_header, segment, segmented};
use bookie_gpui::model::{Cell, ColumnMeta};

const MONO: &str = "monospace";
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ImageKey {
    row: u64,
    column: usize,
    len: usize,
}

pub(crate) struct ImageCacheEntry {
    key: ImageKey,
    image: std::sync::Arc<gpui::Image>,
    label: String,
}

impl GridView {
    pub(crate) fn toggle_detail(&mut self) {
        self.detail_open = !self.detail_open;
        self.row_detail_open = false;
    }

    pub(crate) fn toggle_row_detail(&mut self) {
        self.row_detail_open = !self.row_detail_open;
        self.detail_open = false;
    }

    pub(crate) fn painted_cursor(&self, cx: &gpui::App) -> Option<bookie_results::grid_cursor::Cursor> {
        self.grid(cx).cell_cursor.or_else(|| {
            (self.dataset_count(cx) > 0 && !self.grid(cx).source.columns().is_empty())
                .then_some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
        })
    }

    pub(crate) fn detail_target(&self, cx: &gpui::App) -> Option<(String, Detail)> {
        let cursor = self.painted_cursor(cx)?;
        let dataset_index = self.base(cx).checked_add(u64::try_from(cursor.row).ok()?)?;
        if dataset_index >= self.dataset_count(cx) {
            return None;
        }
        let source = self.source_row(dataset_index, cx);
        let name = self.grid(cx).source.columns().get(cursor.column)?.name.clone();
        let mode = self.binary_mode_for_column(cursor.column, cx);
        let detail = if let Some(cell) = self.cell_ref_at(source, cursor.column, cx) {
            detail_for_cell(cell, mode)
        } else {
            let cell = self.cell_at(source, cursor.column, cx);
            detail_for_cell(&cell, mode)
        };
        Some((name, detail))
    }

    pub(crate) fn detail_image(&self, cx: &gpui::App) -> Option<(std::sync::Arc<gpui::Image>, String)> {
        if self.grid(cx).compare.is_some() {
            return None;
        }
        let cursor = self.painted_cursor(cx)?;
        let dataset_index = self.base(cx).checked_add(u64::try_from(cursor.row).ok()?)?;
        if dataset_index >= self.dataset_count(cx) {
            return None;
        }
        let source = self.source_row(dataset_index, cx);
        let cell = self.cell_ref_at(source, cursor.column, cx)?;
        let (Cell::Bytes(bytes) | Cell::TextBytes(bytes)) = cell else {
            return None;
        };
        let kind = bookie_gpui::image_preview::previewable(bytes)?;
        let key = ImageKey {
            row: source,
            column: cursor.column,
            len: bytes.len(),
        };
        if let Some(entry) = self
            .image_cache
            .borrow()
            .as_ref()
            .filter(|entry| entry.key == key && entry.image.bytes == *bytes)
        {
            return Some((entry.image.clone(), entry.label.clone()));
        }
        let label = format!(
            "{} image · {}",
            kind.label(),
            bookie_app_services::table_sizes::size_label(bytes.len() as u64)
        );
        let image = std::sync::Arc::new(gpui::Image::from_bytes(kind.format(), bytes.clone()));
        *self.image_cache.borrow_mut() = Some(ImageCacheEntry {
            key,
            image: image.clone(),
            label: label.clone(),
        });
        Some((image, label))
    }

    pub(crate) fn row_detail_target(
        &self,
        filter: &str,
        hide_null: bool,
        cx: &gpui::App,
    ) -> Option<Vec<(usize, String, String, bool)>> {
        if self.grid(cx).compare.is_some() {
            return None;
        }
        let cursor = self.painted_cursor(cx)?;
        let dataset_index = self.base(cx).checked_add(u64::try_from(cursor.row).ok()?)?;
        if dataset_index >= self.dataset_count(cx) || cursor.column >= self.grid(cx).source.columns().len() {
            return None;
        }
        let source_row = self.source_row(dataset_index, cx);
        let mut row = self.grid(cx).source.row(source_row);
        for (column, value) in row.iter_mut().enumerate() {
            if let Some(edited_value) = self.cell_edit(cx).edits.get(&(source_row, column)) {
                *value = edited_value.clone();
            }
        }
        Some(filtered_fields(self.grid(cx).source.columns(), &row, filter, hide_null))
    }

    pub(crate) fn detail_sidebar_width(&self, available: f32) -> f32 {
        if !(self.detail_open || self.row_detail_open || self.fk_peek.is_some()) {
            return 0.0;
        }
        (available * 0.36).clamp(size::DETAIL_SIDEBAR_MIN_WIDTH, size::DETAIL_SIDEBAR_WIDTH)
    }

    pub(crate) fn detail_sidebar(&self, theme: Theme, cx: &mut gpui::Context<Self>) -> Option<Stateful<Div>> {
        let panels: Vec<Stateful<Div>> = [
            self.detail_panel(theme, cx),
            self.row_detail_panel(theme, cx),
            self.fk_peek_panel(theme, cx),
        ]
        .into_iter()
        .flatten()
        .collect();
        if panels.is_empty() {
            return None;
        }
        Some(
            div()
                .id("detail-sidebar")
                .debug_selector(|| "detail-sidebar".into())
                .flex_none()
                .w(relative(0.36))
                .min_w(px(size::DETAIL_SIDEBAR_MIN_WIDTH))
                .max_w(px(size::DETAIL_SIDEBAR_WIDTH))
                .flex()
                .flex_col()
                .min_h_0()
                .border_l_1()
                .hairline(theme)
                .bg(rgb(theme.muted))
                .children(panels),
        )
    }

    pub(crate) fn detail_panel(&self, theme: Theme, cx: &gpui::App) -> Option<Stateful<Div>> {
        if !self.detail_open {
            return None;
        }
        let (header, detail) = match self.detail_target(cx) {
            None => (None, None),
            Some((name, detail)) => (Some(div().muted_text(theme).child(name)), Some(detail)),
        };
        let truncated = matches!(&detail, Some(Detail::TruncatedText(_)));
        let muted = theme.muted_foreground;
        let picture = self.detail_image(cx).map(|(image, label)| {
            div()
                .id("cell-detail-image")
                .debug_selector(|| "cell-detail-image".into())
                .mb_2()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    gpui::img(image)
                        .max_w_full()
                        .max_h(px(size::IMAGE_PREVIEW_MAX_HEIGHT))
                        .object_fit(gpui::ObjectFit::Contain)
                        .with_fallback(move || {
                            div()
                                .text_color(rgb(muted))
                                .child("This picture could not be drawn")
                                .into_any_element()
                        }),
                )
                .child(div().caption().muted_text(theme).child(label))
        });
        let body = detail.map_or_else(
            || {
                list_state(
                    ListState::Empty("No cell selected. Select a cell to view its contents"),
                    theme,
                )
            },
            |detail| detail_body(detail, theme),
        );
        let preview_note = truncated.then(|| {
            let message = if self.grid(cx).source.editable()
                && self.grid(cx).cell_cursor.is_some_and(|cursor| {
                    self.grid(cx).source.update_column_not_denied(cursor.column)
                })
            {
                format!(
                    "Previewing first 512 characters · Copy the selected row for the full value · {} opens the editor (1 MiB limit)",
                    bookie_gpui::keymap::full_value_chord().label()
                )
            } else {
                "Previewing first 512 characters · Copy the selected row for the full value".to_string()
            };
            div()
                .id("cell-detail-preview-note")
                .debug_selector(|| "cell-detail-preview-note".into())
                .mt_2()
                .caption()
                .muted_text(theme)
                .child(message)
        });
        Some(
            div()
                .id("cell-detail")
                .debug_selector(|| "cell-detail".into())
                .flex_1()
                .min_h_0()
                .p_2()
                .overflow_y_scroll()
                .children(header)
                .children(picture)
                .child(body)
                .children(preview_note),
        )
    }

    pub(crate) fn row_detail_panel(&self, theme: Theme, cx: &mut gpui::Context<Self>) -> Option<Stateful<Div>> {
        if !self.row_detail_open {
            return None;
        }
        let filter = self.row_detail_filter.read(cx).content().to_string();
        let json = self.row_inspector.json;
        let fields_body = (!json).then(|| {
            self.row_detail_target(&filter, self.row_detail_hide_null, cx)
                .map_or_else(
                    || list_state(ListState::Empty("Select a row to view its values"), theme),
                    |fields| {
                        if fields.is_empty() {
                            return list_state(
                                ListState::Empty("No fields to show. Clear the filter or turn off Hide NULL fields"),
                                theme,
                            )
                            .debug_selector(|| "row-detail-empty".into());
                        }
                        div()
                            .flex()
                            .flex_col()
                            .children(fields.into_iter().map(|(column, name, value, is_null)| {
                                div()
                                    .id(format!("row-detail-field-{column}"))
                                    .debug_selector(move || format!("row-detail-field-{column}"))
                                    .flex()
                                    .flex_col()
                                    .py_1()
                                    .border_b_1()
                                    .hairline(theme)
                                    .child(div().caption().muted_text(theme).child(name))
                                    .child(
                                        div()
                                            .id(format!("row-detail-field-value-{column}"))
                                            .min_w_0()
                                            .when(is_null, |value| {
                                                value.italic().muted_text(theme).aria_label("SQL NULL")
                                            })
                                            .child(value),
                                    )
                            }))
                    },
                )
        });
        let json_body = json.then(|| {
            div()
                .debug_selector(|| "row-detail-json".into())
                .font_family(MONO)
                .whitespace_normal()
                .child(
                    self.row_detail_json_text(cx)
                        .unwrap_or_else(|| "Select a row to view its values".into()),
                )
        });
        let view_switch = div().flex().pb_2().child(segmented(
            [("Fields", false), ("JSON", true)].into_iter().map(|(label, as_json)| {
                segment(("row-detail-view", usize::from(as_json)), label, json == as_json, theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.row_inspector.json = as_json;
                        cx.notify();
                    },
                ))
            }),
            theme,
        ));
        let controls = div()
            .tab_group()
            .flex()
            .items_center()
            .gap_2()
            .pb_2()
            .child(
                div()
                    .id("row-detail-filter")
                    .debug_selector(|| "row-detail-filter".into())
                    .flex_1()
                    .min_w_0()
                    .child(self.row_detail_filter.clone()),
            )
            .child(
                div().debug_selector(|| "row-detail-hide-null".into()).child(
                    Checkbox::new("row-detail-hide-null")
                        .label("Hide NULL fields")
                        .checked(self.row_detail_hide_null)
                        .on_change(cx.listener(|this, checked, _, cx| {
                            this.row_detail_hide_null = *checked;
                            cx.notify();
                        })),
                ),
            );
        Some(
            div()
                .id("row-detail")
                .debug_selector(|| "row-detail".into())
                .flex_1()
                .min_h_0()
                .p_2()
                .overflow_y_scroll()
                .child(section_header("Row details", theme).pb_1())
                .child(view_switch)
                .when(!json, |panel| panel.child(controls))
                .children(fields_body)
                .children(json_body)
                .children(self.referenced_by_section(theme, cx)),
        )
    }
}

impl GridView {
    fn referenced_by_section(&self, theme: Theme, cx: &mut gpui::Context<Self>) -> Option<Div> {
        let keys = self.row_inspector.keys.as_ref()?;
        if keys.table != *self.grid_table() || keys.referenced_by.is_empty() {
            return None;
        }
        let rows = &self.row_inspector.references;
        Some(
            div()
                .debug_selector(|| "row-detail-referenced-by".into())
                .pt_3()
                .flex()
                .flex_col()
                .child(section_header("Referenced by", theme).pb_1())
                .when(rows.is_empty(), |section| {
                    section.child(list_state(ListState::Loading("Counting…"), theme))
                })
                .children(rows.iter().enumerate().map(|(index, reference)| {
                    let clickable = reference.count.is_ok() && !reference.sql.is_empty();
                    div()
                        .id(("row-detail-reference", index))
                        .debug_selector(move || format!("row-detail-reference-{index}"))
                        .flex()
                        .justify_between()
                        .gap_2()
                        .py_1()
                        .border_b_1()
                        .hairline(theme)
                        .when(clickable, |row| {
                            row.cursor_pointer()
                                .text_color(rgb(crate::surfaces::link_colour(theme)))
                        })
                        .child(crate::surfaces::truncated("label", reference.label.clone()))
                        .child(
                            div()
                                .flex_none()
                                .muted_text(theme)
                                .child(crate::row_inspector_ui::count_label(&reference.count)),
                        )
                        .when(clickable, |row| {
                            row.on_click(cx.listener(move |this, _, _, cx| {
                                this.open_reference(index, cx);
                                cx.notify();
                            }))
                        })
                })),
        )
    }
}

fn filtered_fields(
    columns: &[ColumnMeta],
    row: &[Cell],
    filter: &str,
    hide_null: bool,
) -> Vec<(usize, String, String, bool)> {
    let filter = filter.to_lowercase();
    columns
        .iter()
        .enumerate()
        .filter_map(|(index, column)| {
            let cell = row.get(index);
            if hide_null && matches!(cell, Some(Cell::Null)) {
                return None;
            }
            let is_null = matches!(cell, Some(Cell::Null));
            let value = match cell {
                Some(Cell::Null) => "∅".into(),
                Some(cell) => bookie_gpui::preview::cell_preview(cell),
                None => "Missing value".into(),
            };
            if !filter.is_empty()
                && !column.name.to_lowercase().contains(&filter)
                && !value.to_lowercase().contains(&filter)
            {
                return None;
            }
            Some((index, column.name.clone(), value, is_null))
        })
        .collect()
}

fn detail_body(detail: Detail, theme: Theme) -> Div {
    match detail {
        Detail::Null => div().child("NULL").italic().muted_text(theme),
        Detail::Text(text) => div().child(text),
        Detail::TruncatedText(text) => div().child(text),
        Detail::Json { pretty } => div().font_family(MONO).child(pretty),
        Detail::Hex {
            lines,
            total,
            shown,
            decoded,
        } => div()
            .font_family(MONO)
            .flex()
            .flex_col()
            .children(
                lines
                    .into_iter()
                    .map(|line| div().child(format!("{:08x}  {:<47}  {}", line.offset, line.hex, line.ascii))),
            )
            .when_some(decoded, |panel, (label, decoded)| {
                panel.child(div().mt_2().child(div().muted_text(theme).child(label)).child(decoded))
            })
            .when(shown < total, |panel| {
                panel.child(
                    div()
                        .muted_text(theme)
                        .child(format!("showing {shown} of {total} bytes")),
                )
            }),
    }
}

fn detail_for_cell(cell: &Cell, mode: crate::binary_mode::BinaryMode) -> Detail {
    match (cell, mode) {
        (Cell::Bytes(bytes) | Cell::TextBytes(bytes), mode) if mode != crate::binary_mode::BinaryMode::Hex => {
            Detail::Text(crate::binary_mode::detail_text(bytes, mode))
        }
        _ => detail_of(cell),
    }
}

#[cfg(test)]
mod tests {
    use bookie_core::Value;

    use super::filtered_fields;
    use bookie_gpui::model::ColumnMeta;

    fn column(name: &str) -> ColumnMeta {
        ColumnMeta {
            name: name.into(),
            width: 100.0,
            numeric: false,
            data_type: String::new(),
            primary_key: false,
        }
    }

    #[test]
    fn row_details_filter_names_and_display_values_without_losing_typed_nulls() {
        let columns = [
            column("tag"),
            column("tag"),
            column("empty"),
            column("optional"),
            column("payload"),
            column("unicode"),
            column("literal_null"),
        ];
        let row = [
            Value::Text("first".into()),
            Value::Text("second".into()),
            Value::Text(String::new()),
            Value::Null,
            Value::Undecodable("numeric".into()),
            Value::Text("Café 🧪".into()),
            Value::Text("NULL".into()),
        ];

        assert_eq!(
            filtered_fields(&columns, &row, "tag", false)
                .iter()
                .map(|(index, name, _, _)| (*index, name.as_str()))
                .collect::<Vec<_>>(),
            [(0, "tag"), (1, "tag")]
        );
        assert_eq!(filtered_fields(&columns, &row, "🧪", false)[0].0, 5);
        assert_eq!(filtered_fields(&columns, &row, "CAFÉ", false)[0].0, 5);
        assert_eq!(filtered_fields(&columns, &row, "undecodable", false)[0].0, 4);

        let visible = filtered_fields(&columns, &row, "", true);
        assert_eq!(
            visible.iter().map(|field| field.0).collect::<Vec<_>>(),
            [0, 1, 2, 4, 5, 6]
        );
        assert_eq!(visible[2].2, "");
        assert_eq!(visible[3].2, "<undecodable numeric>");
        assert_eq!(filtered_fields(&columns, &row, "NULL", true)[0].0, 6);
        assert_eq!(filtered_fields(&columns, &row, "NULL", false)[0].0, 6);
    }

    #[test]
    fn row_fields_distinguish_sql_null_from_literal_null() {
        let columns = [column("nullable"), column("literal")];
        let row = [Value::Null, Value::Text("NULL".into())];
        let fields = filtered_fields(&columns, &row, "", false);

        assert_eq!(fields[0], (0, "nullable".into(), "∅".into(), true));
        assert_eq!(fields[1], (1, "literal".into(), "NULL".into(), false));
    }
}
