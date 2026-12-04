use bookie_core::ColumnInfo;
use bookie_gpui::source::ViewAccess;

use crate::save_ui::{ReviewLabels, SaveRequest};
use crate::surfaces::{ButtonKind, button, task_bar};
use crate::*;

pub(crate) struct InsertField {
    pub name: String,
    pub input: Entity<TextInput>,
    pub nullable: bool,
    pub explicit_null: bool,
}

#[derive(Default)]
pub(crate) struct InsertState {
    pub open: bool,
    pub loading: bool,
    pub focus_input: bool,
    pub fields: Vec<InsertField>,
    pub prefill: Option<Vec<(String, String)>>,
}

impl GridView {
    pub(crate) fn focus_insert_form_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.insert.focus_input) {
            return;
        }
        if let Some(field) = self.insert.fields.first() {
            window.focus(&field.input.read(cx).focus_handle(cx), cx);
        }
    }

    pub(crate) fn open_insert_form(&mut self, cx: &mut Context<Self>) {
        if self.grid.compare.is_some() {
            self.status = "Leave compare mode before adding a row".into();
            return;
        }
        if !self.grid.cell_edit.edits.is_empty() {
            self.status = "Save or discard the pending edits before adding a row".into();
            return;
        }
        if self.form_open() || self.insert.loading {
            return;
        }
        let Some(live) = self.save_session() else {
            return;
        };
        if let Some(refusal) = self.source.view_access().and_then(ViewAccess::insert_refusal) {
            self.status = refusal;
            return;
        }
        self.insert.loading = true;
        let table = self.catalog.grid_table.clone();
        let asked = (self.save.generation, table.clone(), live.writable);
        let asked_session = live.clone();
        self.status = "Reading the table's columns…".into();
        cx.spawn(async move |this, cx| {
            let columns = cx
                .background_executor()
                .spawn(async move { live.table_columns(&table) })
                .await;
            this.update(cx, |this, cx| {
                this.insert.loading = false;
                let now = (
                    this.save.generation,
                    this.catalog.grid_table.clone(),
                    this.live.as_ref().and_then(|live| live.writable),
                );
                if now != asked || !this.is_current_session(&asked_session) || this.import.open || this.structure.open {
                    this.status.clear();
                    cx.notify();
                    return;
                }
                match columns {
                    Ok(columns) => this.show_insert_form(&columns, cx),
                    Err(message) => this.report_failure("add a row", &message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn duplicate_active_row_enabled(&self) -> bool {
        self.row_change_enabled() && self.grid.cell_cursor.is_some() && !self.grid_is_query
    }

    pub(crate) fn duplicate_active_row(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.grid.cell_cursor.filter(|_| self.duplicate_active_row_enabled()) else {
            return;
        };
        let source_row = self.source_row(self.base() + cursor.row as u64);
        let values = self
            .column_names()
            .into_iter()
            .zip(self.source.row(source_row))
            .map(|(name, cell)| {
                let text = match &cell {
                    Cell::Null | Cell::Bytes(_) | Cell::TextBytes(_) | Cell::Undecodable(_) => String::new(),
                    other => other.display(),
                };
                (name, text)
            })
            .collect();
        self.insert.prefill = Some(values);
        self.open_insert_form(cx);
        if !self.insert.loading && !self.insert.open {
            self.insert.prefill = None;
        }
    }

    fn show_insert_form(&mut self, columns: &[ColumnInfo], cx: &mut Context<Self>) {
        let prefill = self.insert.prefill.take().unwrap_or_default();
        let fields: Vec<InsertField> = columns
            .iter()
            .filter(|column| !column.is_auto_increment && !column.is_generated)
            .map(|column| {
                let hint = match &column.default_value {
                    Some(_) => format!("{} (default if empty)", column.data_type),
                    None => column.data_type.clone(),
                };
                let input = cx.new(|cx| TextInput::new(&hint, cx));
                if let Some((_, text)) = prefill.iter().find(|(name, _)| *name == column.name) {
                    input.update(cx, |input, cx| input.set_content(text, cx));
                }
                cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Submit) {
                        this.review_insert(cx);
                    }
                })
                .detach();
                InsertField {
                    name: column.name.clone(),
                    input,
                    nullable: column.nullable,
                    explicit_null: false,
                }
            })
            .collect();
        if fields.is_empty() {
            self.status = "Every column of this table is filled in by the database".into();
            return;
        }
        self.insert.fields = fields;
        self.insert.open = true;
        self.insert.focus_input = true;
        self.restore_grid_focus = false;
        self.status = "Fill in the new row, then review it".into();
    }

    pub(crate) fn close_insert_form(&mut self) {
        self.insert.open = false;
        self.insert.focus_input = false;
        self.insert.prefill = None;
        self.insert.fields.clear();
        self.restore_grid_focus = true;
    }

    pub(crate) fn cancel_insert_form(&mut self, cx: &mut Context<Self>) {
        self.close_insert_form();
        self.status = "Canceled the new row".into();
        cx.notify();
    }

    pub(crate) fn review_insert(&mut self, cx: &mut Context<Self>) {
        if !self.insert.open {
            return;
        }
        let Some(live) = self.save_session() else {
            return;
        };
        let values: Vec<(String, Option<String>)> = self
            .insert
            .fields
            .iter()
            .map(|field| {
                (
                    field.name.clone(),
                    (!field.explicit_null).then(|| field.input.read(cx).content().to_string()),
                )
            })
            .collect();
        let labels = ReviewLabels {
            title: format!("Insert 1 row into {}?", self.catalog.grid_table.name),
            done: "Inserted 1 row".into(),
            cancelled: "Canceled the insert; no row was added",
            review: "Review the new row, then insert or cancel".into(),
            confirm: "Insert",
            destructive: false,
            note: None,
            reconnect: None,
        };
        self.prepare(live, SaveRequest::Insert(values), labels, cx);
    }

    pub(crate) fn insert_form(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if !self.insert.open || self.save.pending.is_some() || self.save.busy {
            return None;
        }
        let fields = self.insert.fields.iter().enumerate().map(|(index, field)| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().text_color(rgb(theme.muted_foreground)).child(field.name.clone()))
                .child(if field.explicit_null {
                    div().w(px(size::FORM_CONTROL * 4.0)).child("SQL NULL")
                } else {
                    div().w(px(size::FORM_CONTROL * 4.0)).child(field.input.clone())
                })
                .children(field.nullable.then(|| {
                    let label = if field.explicit_null { "Use input" } else { "Set NULL" };
                    button(ButtonKind::Ghost, ("insert-null", index), label, theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(field) = this.insert.fields.get_mut(index) {
                                field.explicit_null = !field.explicit_null;
                                cx.notify();
                            }
                        },
                    ))
                }))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .min_h_0()
                .child(task_bar("Add row", theme))
                .child(
                    div()
                        .id("insert-fields")
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_2()
                        .child(div().flex().flex_wrap().gap_3().children(fields)),
                )
                .child(
                    div()
                        .debug_selector(|| "insert-footer".into())
                        .flex()
                        .flex_wrap()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(size::TEXT_SMALL))
                                .text_color(rgb(theme.muted_foreground))
                                .child("Leave a field empty to let the database fill it in. Press Enter in a field to review."),
                        )
                        .child(
                            button(ButtonKind::Primary, "review-insert", "Review", theme)
                                .on_click(cx.listener(|this, _, _, cx| this.review_insert(cx))),
                        )
                        .child(
                            button(ButtonKind::Ghost, "cancel-insert", "Cancel", theme)
                                .debug_selector(|| "cancel-insert".into())
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_insert_form(cx))),
                        ),
                ),
        )
    }
}
