use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use bookie_app_services::cell_save_plan::CellChange;
use bookie_core::{ColumnInfo, QueryResultBudget, TableInfo};
use bookie_gpui::live::LiveSession;
use bookie_gpui::model::ColumnMeta;
use bookie_gpui::save_check::{CellCheck, cell_checks};
use bookie_gpui::shell::table_label;
use gpui::{Context, InteractiveElement, IntoElement, Window};
use gpui_component::Disableable as _;
use gpui_component::menu::DropdownMenu as _;
use uuid::Uuid;

use crate::catalog_nav::TableOpenAction;
use crate::grid::row_review::EditSendMode;
use crate::save_ui::{ReviewLabels, SaveRequest};
use crate::surfaces::{Bar, select_button};
use crate::{GridView, Tab, Theme};

const MAX_DRAFTS: usize = 16;
const MAX_DRAFT_CHANGES: usize = 512;
const MAX_DRAFT_BYTES: usize = 2 * 1024 * 1024;

pub(crate) struct GridDraft {
    pub id: Uuid,
    connection: Uuid,
    stamp: Option<String>,
    database: String,
    connection_label: String,
    table: TableInfo,
    pub columns: Vec<ColumnMeta>,
    pub changes: Vec<CellChange>,
}

impl GridDraft {
    pub(crate) fn matches_session(&self, live: &LiveSession) -> bool {
        live.writable == Some(self.connection) && live.stamp == self.stamp && live.database_label() == self.database
    }

    pub(crate) fn checks(&self) -> Vec<CellCheck> {
        cell_checks(
            &self.columns,
            self.changes
                .iter()
                .map(|change| (&change.original_row[..], change.column, &change.new_value)),
        )
    }

    pub(crate) fn validate_columns(&self, columns: &[ColumnInfo]) -> Result<(), String> {
        let captured = self
            .columns
            .iter()
            .map(|column| (&column.name, &column.data_type, column.primary_key))
            .collect::<BTreeSet<_>>();
        let current = columns
            .iter()
            .map(|column| (&column.name, &column.data_type, column.primary_key))
            .collect::<BTreeSet<_>>();
        if captured.len() != self.columns.len() || captured != current || current.len() != columns.len() {
            return Err("The draft table's columns changed. Discard the draft and edit the table again".into());
        }
        Ok(())
    }

    fn columns_match(&self, columns: &[ColumnMeta]) -> bool {
        let current: HashMap<_, _> = columns.iter().map(|column| (column.name.as_str(), column)).collect();
        current.len() == columns.len()
            && self.columns.len() == columns.len()
            && self.columns.iter().all(|saved| {
                current.get(saved.name.as_str()).is_some_and(|column| {
                    column.primary_key == saved.primary_key && column.data_type == saved.data_type
                })
            })
    }
}

impl GridView {
    pub(crate) fn draft_mode_active(&self) -> bool {
        self.cell_edit.send_mode == EditSendMode::Draft && self.edit_send_mode_available()
    }

    fn capture_draft_changes(&self) -> Result<Vec<CellChange>, String> {
        if self.cell_edit.edits.len() > MAX_DRAFT_CHANGES {
            return Err(format!("Queue at most {MAX_DRAFT_CHANGES} cell changes in a draft"));
        }
        let mut budget = QueryResultBudget::with_limits(2 * MAX_DRAFT_CHANGES, MAX_DRAFT_BYTES);
        self.cell_edit
            .edits
            .iter()
            .map(|(&(row, column), new_value)| {
                let original_row = self
                    .source
                    .row_ref(row)
                    .filter(|cells| cells.len() == self.source.columns().len() && column < cells.len())
                    .ok_or("The original row is unavailable. Refresh before making a new draft")?;
                if !budget.admit(original_row) || !budget.admit(std::slice::from_ref(new_value)) {
                    return Err("Draft changes exceed the 2 MiB limit".into());
                }
                Ok(CellChange {
                    original_row: original_row.to_vec(),
                    column,
                    new_value: new_value.clone(),
                })
            })
            .collect()
    }

    pub(crate) fn queue_grid_edits(&mut self, live: &LiveSession, cx: &mut Context<Self>) {
        let Some(connection) = live.writable else {
            return;
        };
        let table = self.catalog.grid_table.clone();
        let problem = if self
            .cell_edit
            .drafts
            .iter()
            .any(|draft| draft.matches_session(live) && draft.table == table)
        {
            Some("Review or discard the queued draft for this table first")
        } else if self.cell_edit.drafts.len() >= MAX_DRAFTS {
            Some("Review or discard a draft before adding another")
        } else if !self.source.columns().iter().any(|column| column.primary_key) {
            Some("Drafts require a primary key to identify the edited rows")
        } else {
            None
        };
        if let Some(problem) = problem {
            self.status = problem.into();
            cx.notify();
            return;
        }
        let changes = match self.capture_draft_changes() {
            Ok(changes) if !changes.is_empty() => changes,
            Ok(_) => return,
            Err(message) => {
                self.status = message;
                cx.notify();
                return;
            }
        };
        let draft = GridDraft {
            id: Uuid::new_v4(),
            connection,
            stamp: live.stamp.clone(),
            database: live.database_label().into(),
            connection_label: live
                .saved
                .as_ref()
                .map_or_else(|| live.label.clone(), |(_, label)| label.clone()),
            table,
            columns: self.source.columns().to_vec(),
            changes,
        };
        self.status = format!("Queued draft for {}", table_label(&draft.table));
        self.cell_edit.drafts.push(Arc::new(draft));
        self.cell_edit.edits.clear();
        self.reset_edit_history();
        self.edits_changed();
        cx.notify();
    }

    pub(crate) fn queued_draft_edit_count(&self) -> usize {
        self.cell_edit.drafts.iter().map(|draft| draft.changes.len()).sum()
    }

    pub(crate) fn grid_draft(&self, id: Uuid) -> Option<&Arc<GridDraft>> {
        self.cell_edit.drafts.iter().find(|draft| draft.id == id)
    }

    pub(crate) fn can_edit_draft_table(&mut self, cx: &mut Context<Self>) -> bool {
        if self.draft_mode_active()
            && self.live.as_ref().is_some_and(|live| {
                self.cell_edit
                    .drafts
                    .iter()
                    .any(|draft| draft.matches_session(live) && draft.table == self.catalog.grid_table)
            })
        {
            self.status = "Review or discard the queued draft for this table before editing it again".into();
            cx.notify();
            return false;
        }
        true
    }

    pub(crate) fn remove_grid_draft(&mut self, id: Option<Uuid>) {
        if let Some(id) = id {
            self.cell_edit.drafts.retain(|draft| draft.id != id);
        }
    }

    pub(crate) fn review_grid_draft(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.grid_draft_for_review(id, cx) else {
            return;
        };
        if !matches!(self.tabs.current(), Tab::Table(table) if *table == draft.table && *table == self.catalog.grid_table)
            || self.grid_is_query
        {
            self.open_table_for(&draft.table, TableOpenAction::ReviewDraft(id), window, cx);
            return;
        }
        self.prepare_grid_draft(id, cx);
    }

    fn grid_draft_for_review(&mut self, id: Uuid, cx: &mut Context<Self>) -> Option<Arc<GridDraft>> {
        let draft = self.grid_draft(id)?.clone();
        if self.live.as_ref().is_none_or(|live| !draft.matches_session(live)) {
            self.status = "Open the draft's original connection to review it".into();
        } else if self.form_open() || self.has_view_edits() || self.save.busy || self.save.pending.is_some() {
            self.status = "Resolve active edits and reviews before opening a draft".into();
        } else {
            return Some(draft);
        }
        cx.notify();
        None
    }

    pub(crate) fn prepare_grid_draft(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(draft) = self.grid_draft_for_review(id, cx) else {
            return;
        };
        if !matches!(self.tabs.current(), Tab::Table(table) if *table == draft.table && *table == self.catalog.grid_table)
            || self.grid_is_query
        {
            return;
        }
        let Some(live) = self.save_session() else {
            cx.notify();
            return;
        };
        if !draft.columns_match(self.source.columns()) {
            self.status = "The draft table's columns changed. Discard the draft and edit the table again".into();
            cx.notify();
            return;
        }
        let label = table_label(&draft.table);
        let labels = ReviewLabels {
            title: format!("Apply draft to {label}?"),
            done: format!("Applied draft to {label}"),
            cancelled: "Canceled the review; the draft is still queued",
            review: "Review the draft, then apply or cancel".into(),
            confirm: "Apply draft",
            destructive: false,
            note: None,
            reconnect: None,
        };
        live.forget_columns();
        self.prepare(live, SaveRequest::Draft(draft), labels, cx);
    }

    pub(crate) fn draft_queue_button(&self, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.cell_edit.drafts.is_empty() {
            return None;
        }
        let view = cx.entity().downgrade();
        let entries = self
            .cell_edit
            .drafts
            .iter()
            .map(|draft| {
                let table = format!("{} · {}", table_label(&draft.table), draft.connection_label);
                let name = format!("Review {table}");
                let available = self.live.as_ref().is_some_and(|live| draft.matches_session(live));
                (draft.id, table, name, available)
            })
            .collect::<Vec<_>>();
        let title = format!("Drafts ({})", entries.len());
        let busy = self.save.busy || self.save.pending.is_some();
        Some(
            select_button(
                "grid-draft-queue",
                Some(&title),
                "Queued grid drafts",
                Bar::Small,
                theme,
            )
            .debug_selector(|| "grid-draft-queue".into())
            .disabled(busy)
            .dropdown_menu(move |menu, _, _| {
                entries.iter().fold(menu, |menu, (id, table, name, available)| {
                    let id = *id;
                    let review = view.clone();
                    let discard = view.clone();
                    menu.item(
                        crate::menus::item(name.clone(), None, None, false)
                            .disabled(!available)
                            .on_click(move |_, window, cx| {
                                let _ = review.update(cx, |this, cx| this.review_grid_draft(id, window, cx));
                            }),
                    )
                    .item(
                        crate::menus::destructive_item(format!("Discard {table} draft"), None, None).on_click(
                            move |_, _, cx| {
                                let _ = discard.update(cx, |this, cx| {
                                    if !this.save.busy && this.save.pending.is_none() {
                                        this.remove_grid_draft(Some(id));
                                        cx.notify();
                                    }
                                });
                            },
                        ),
                    )
                    .separator()
                })
            }),
        )
    }
}
