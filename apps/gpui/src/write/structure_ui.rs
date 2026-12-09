use bookie_app_services::structure_change_plan::StructureChangeKind;
use bookie_gpui::theme::Tokens as _;

use crate::save_ui::{ReviewLabels, SaveRequest};
use crate::surfaces::{ButtonKind, button, task_bar, task_bar_frame};
use crate::*;

pub(crate) const STRUCTURE_CHANGE_NOTE: &str = "This changes the table's structure for everyone using the database, and \
most databases cannot undo it. A connection that needs approval will ask before it runs.";

fn show_create_script(
    view_definition: Result<Option<String>, String>,
    table_script: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    match view_definition {
        Ok(Some(definition)) => Ok(definition),
        Ok(None) => table_script(),
        Err(message) => Err(message),
    }
}

#[derive(Default)]
pub(crate) struct StructureState {
    pub open: bool,
    pub kind: Option<StructureChangeKind>,
    pub info: Option<String>,
    pub input: Option<Entity<TextInput>>,
    pub info_request: u64,
    pub info_private: bool,
}

pub(crate) fn is_destructive(kind: StructureChangeKind) -> bool {
    matches!(
        kind,
        StructureChangeKind::DropColumn
            | StructureChangeKind::DropIndex
            | StructureChangeKind::DropForeignKey
            | StructureChangeKind::TruncateTable
            | StructureChangeKind::DropTable
    )
}

impl GridView {
    pub(crate) fn row_change_enabled(&self, cx: &App) -> bool {
        self.can_change_table(cx)
            && self.cell_edit(cx).edits.is_empty()
            && self.grid(cx).compare.is_none()
            && !self.form_open()
    }

    pub(crate) fn open_structure_bar(&mut self, kind: StructureChangeKind, cx: &mut Context<Self>) {
        if self.grid(cx).compare.is_some() {
            self.status = "Leave compare mode before changing the structure".into();
            return;
        }
        if !self.cell_edit(cx).edits.is_empty() {
            self.status = "Save or discard the pending edits before changing the structure".into();
            return;
        }
        if self.form_open() || self.insert.loading || self.save_session(cx).is_none() {
            return;
        }
        let input = self.structure.input.get_or_insert_with(|| {
            let input = cx.new(|cx| TextInput::new("", cx));
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Submit) {
                    this.review_structure(cx);
                }
            })
            .detach();
            input
        });
        input.update(cx, |input, cx| {
            input.set_placeholder(kind.hint(), cx);
            input.set_accessibility_label(kind.title(), cx);
            input.set_content("", cx);
        });
        self.structure.kind = Some(kind);
        self.structure.info = None;
        self.structure.open = true;
        self.status = format!("{}: {}", kind.title(), kind.hint());
        cx.notify();
    }

    pub(crate) fn close_structure_bar(&mut self) {
        self.structure.open = false;
        self.structure.info = None;
    }

    pub(crate) fn foreign_key_change_enabled(&self, cx: &App) -> bool {
        self.row_change_enabled(cx)
            && self
                .live
                .as_ref()
                .is_some_and(|live| bookie_core::sql_dialect::alters_foreign_keys(&live.driver_id))
    }

    pub(crate) fn structure_info_enabled(&self, cx: &App) -> bool {
        self.shows_live_table() && self.grid(cx).compare.is_none() && self.structure.info.is_none()
    }

    pub(crate) fn show_structure(&mut self, cx: &mut Context<Self>) {
        self.read_structure_panel(false, cx);
    }

    pub(crate) fn show_create_table(&mut self, cx: &mut Context<Self>) {
        self.read_structure_panel(true, cx);
    }

    pub(crate) fn begin_info_request(&mut self) -> u64 {
        self.structure.info_request += 1;
        self.structure.info_request
    }

    pub(crate) fn show_info(&mut self, request: u64, text: String, private: bool) -> bool {
        if request != self.structure.info_request {
            return false;
        }
        self.structure.info = Some(text);
        self.structure.info_private = private;
        true
    }

    fn read_structure_panel(&mut self, as_script: bool, cx: &mut Context<Self>) {
        let Some(live) = self.live.clone().filter(|_| self.structure_info_enabled(cx)) else {
            return;
        };
        let request = self.begin_info_request();
        let table = self.grid_table().clone();
        self.status = format!("Reading the structure of {}…", table.name);
        cx.spawn(async move |this, cx| {
            let asked = table.clone();
            let owning_connection = live.clone();
            let read = cx
                .background_executor()
                .spawn(async move {
                    if as_script {
                        return show_create_script(live.view_definition(&table), || {
                            let columns = live.table_columns(&table)?;
                            let structure = live.table_structure(&table)?;
                            let indexes = structure.indexes_supported.then_some(structure.indexes.as_slice());
                            let keys = structure
                                .foreign_keys_supported
                                .then_some(structure.foreign_keys.as_slice());
                            bookie_app_services::structure_summary::create_table_script(
                                &live.driver_id,
                                table.schema.as_deref(),
                                &table.name,
                                &columns,
                                indexes,
                                keys,
                            )
                        });
                    }
                    let columns = live.table_columns(&table)?;
                    let structure = live.table_structure(&table)?;
                    Ok(bookie_app_services::structure_summary::structure_summary(
                        &columns,
                        structure.indexes_supported.then_some(structure.indexes.as_slice()),
                        structure
                            .foreign_keys_supported
                            .then_some(structure.foreign_keys.as_slice()),
                    ))
                })
                .await;
            this.update(cx, |this, cx| {
                if !this.is_current_session(&owning_connection) || *this.grid_table() != asked {
                    return;
                }
                match read {
                    Ok(text) => {
                        if this.show_info(request, text, false) {
                            this.status = format!("Structure of {}", asked.name);
                        }
                    }
                    Err(message) => this.report_failure("read the structure", &message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn structure_info_panel(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let text = self.structure.info.clone()?;
        Some(
            task_bar_frame(theme)
                .items_start()
                .child(
                    div()
                        .id("structure-info")
                        .flex_1()
                        .min_w_0()
                        .max_h(px(size::STRUCTURE_PANEL_MAX_HEIGHT))
                        .overflow_y_scroll()
                        .caption()
                        .child(text),
                )
                .child(
                    button(ButtonKind::Ghost, "close-structure-info", "Close", theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.structure.info = None;
                            cx.notify();
                        },
                    )),
                ),
        )
    }

    pub(crate) fn cancel_structure_bar(&mut self, cx: &mut Context<Self>) {
        self.close_structure_bar();
        self.status = "Canceled the structure change".into();
        cx.notify();
    }

    pub(crate) fn review_structure(&mut self, cx: &mut Context<Self>) {
        let (Some(input), Some(kind)) = (
            self.structure.input.clone().filter(|_| self.structure.open),
            self.structure.kind,
        ) else {
            return;
        };
        let text = input.read(cx).content().trim().to_string();
        let Some(live) = self.save_session(cx) else {
            return;
        };
        let mut words = text.split_whitespace();
        let first = words.next().unwrap_or_default();
        let unique = kind == StructureChangeKind::AddIndex && first.eq_ignore_ascii_case("unique");
        let comment_change = matches!(
            kind,
            StructureChangeKind::EditTableComment | StructureChangeKind::EditColumnComment
        );
        let name = if unique {
            words.next().unwrap_or_default()
        } else if comment_change {
            ""
        } else {
            first
        }
        .to_string();
        let confirm = if unique { "Create unique index" } else { kind.title() };
        let labels = ReviewLabels {
            title: if comment_change {
                format!("{confirm} on {}?", self.grid_table().name)
            } else {
                format!("{confirm} {name} on {}?", self.grid_table().name)
            },
            done: if comment_change {
                "Comment updated".into()
            } else {
                format!("{confirm} {name}: done")
            },
            cancelled: "Canceled the change; no database changes were made",
            review: "Review the change, then apply or cancel".into(),
            confirm,
            destructive: is_destructive(kind),
            note: Some(
                if matches!(
                    kind,
                    StructureChangeKind::TruncateTable | StructureChangeKind::DropTable
                ) {
                    "This permanently deletes data and cannot be undone. Rows and tables that depend on it may be \
                 affected, and a connection that needs approval will ask before it runs."
                } else if kind == StructureChangeKind::AddForeignKey {
                    "This checks every existing row and can block writes to both tables while it runs. Deleting or \
                 changing a referenced row will fail afterwards. Most databases cannot undo it, and a connection \
                 that needs approval will ask before it runs."
                } else {
                    STRUCTURE_CHANGE_NOTE
                },
            ),
            reconnect: match kind {
                StructureChangeKind::RenameTable => Some(bookie_core::TableInfo {
                    schema: self.grid_table().schema.clone(),
                    name: name.clone(),
                }),
                StructureChangeKind::DropTable => Some(self.grid_table().clone()),
                _ => None,
            },
        };
        self.prepare(live, SaveRequest::Structure(kind, text), labels, cx);
    }

    pub(crate) fn structure_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let input = self.structure.input.clone()?;
        let kind = self.structure.kind?;
        if !self.structure.open || self.save.in_flight() {
            return None;
        }
        Some(
            task_bar(kind.title(), theme)
                .child(div().flex_1().min_w_0().child(input))
                .child(
                    button(ButtonKind::Primary, "review-structure", "Review", theme)
                        .on_click(cx.listener(|this, _, _, cx| this.review_structure(cx))),
                )
                .child(
                    button(ButtonKind::Ghost, "cancel-structure", "Cancel", theme)
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_structure_bar(cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::show_create_script;
    use std::cell::Cell;

    #[test]
    fn unsupported_or_failed_view_lookup_does_not_fall_back_to_table_ddl() {
        for message in ["view definitions are unsupported", "permission denied"] {
            let generated_table_ddl = Cell::new(false);
            let result = show_create_script(Err(message.into()), || {
                generated_table_ddl.set(true);
                Ok("CREATE TABLE orders (id INTEGER)".into())
            });

            assert_eq!(result, Err(message.into()));
            assert!(!generated_table_ddl.get());
        }
    }

    #[test]
    fn confirmed_table_uses_generated_table_ddl() {
        let result = show_create_script(Ok(None), || Ok("CREATE TABLE orders (id INTEGER)".into()));

        assert_eq!(result, Ok("CREATE TABLE orders (id INTEGER)".into()));
    }
}
