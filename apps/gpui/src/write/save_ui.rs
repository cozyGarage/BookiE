use bookie_gpui::theme::Tokens as _;
use std::sync::Arc;

use bookie_app_services::cell_save_plan::{
    CellChange, CellSavePlan, SaveTarget, plan_cell_saves, plan_row_deletes, plan_row_insert_named,
};
use bookie_app_services::csv_import_plan::plan_csv_import;
use bookie_app_services::structure_change_plan::{plan_add_columns, plan_create_table};
use bookie_gpui::live::{LiveSession, SaveFailure, WriteSession};
use bookie_gpui::messages::plural;
use bookie_gpui::save_check::{CellCheck, SaveCheck, cell_checks, warning};
use bookie_gpui::source::ViewAccess;

use crate::grid::draft_review::GridDraft;
use crate::surfaces::tip;
use crate::surfaces::{ButtonKind, button, compact_button, sql_preview, task_bar_frame, task_title};
use crate::*;

type PreparedSave = (
    CellSavePlan,
    Option<ForeignKeyReview>,
    Option<crate::transfer::typed_import::TypedImport>,
    bookie_app_services::write_capabilities::TableWriteIntent,
);

struct ForeignKeyReview {
    source: bookie_core::TableInfo,
    target: bookie_core::TableInfo,
    source_columns: Vec<bookie_core::ColumnInfo>,
    target_columns: Vec<bookie_core::ColumnInfo>,
}

impl ForeignKeyReview {
    fn verify(&self, live: &LiveSession) -> Result<(), String> {
        if live.diagram_columns(&self.source)? != self.source_columns
            || live.diagram_columns(&self.target)? != self.target_columns
        {
            return Err("The relationship tables changed since review. Refresh the diagram and review again".into());
        }
        Ok(())
    }
}

type SaveOutcome = Result<
    (
        Arc<WriteSession>,
        Result<bookie_core::TransactionExecResult, SaveFailure>,
    ),
    String,
>;

#[derive(Default)]
pub(crate) struct SaveState {
    pub write: Option<(uuid::Uuid, Arc<WriteSession>)>,
    pub pending: Option<PendingSave>,
    pub busy: bool,
    cancellation: Option<tokio_util::sync::CancellationToken>,
    pub generation: u64,
    pub active_generation: Option<u64>,
    pub banner: Option<(String, bool)>,
    pub banner_serial: u64,
    refresh_diagram: Option<Option<String>>,
    pub reconnect_after: Option<bookie_core::TableInfo>,
    pub diagram_after_reconnect: Option<Option<String>>,
    pub checks: Vec<CellCheck>,
    applying_draft: Option<uuid::Uuid>,
}

impl SaveState {
    pub(crate) fn in_flight(&self) -> bool {
        self.busy || self.pending.is_some()
    }
}

pub(crate) struct PendingSave {
    relationship: Option<ForeignKeyReview>,
    draft: Option<uuid::Uuid>,
    diagram: Option<(u64, Option<Vec<bookie_core::ColumnInfo>>)>,
    pub plan: CellSavePlan,
    typed_import: Option<crate::transfer::typed_import::TypedImport>,
    write_intent: bookie_app_services::write_capabilities::TableWriteIntent,
    pub title: String,
    pub done: String,
    pub cancelled: &'static str,
    pub confirm: &'static str,
    pub destructive: bool,
    pub note: Option<&'static str>,
    pub reconnect: Option<bookie_core::TableInfo>,
    pub generation: u64,
    pub table: bookie_core::TableInfo,
    pub checks: Vec<CellCheck>,
}

pub(crate) enum SaveRequest {
    Edits(Vec<CellChange>),
    Draft(Arc<GridDraft>),
    Deletes(Vec<Vec<bookie_core::Value>>),
    Insert(Vec<(String, Option<String>)>),
    Import(std::path::PathBuf, bookie_app_services::csv_import_plan::ImportChoices),
    Structure(bookie_app_services::structure_change_plan::StructureChangeKind, String),
}

pub(crate) struct ReviewLabels {
    pub title: String,
    pub done: String,
    pub cancelled: &'static str,
    pub review: String,
    pub confirm: &'static str,
    pub destructive: bool,
    pub note: Option<&'static str>,
    pub reconnect: Option<bookie_core::TableInfo>,
}

const MAX_DELETE_ROWS: u64 = 500;

fn view_refusal(request: &SaveRequest, access: &ViewAccess) -> Option<String> {
    match request {
        SaveRequest::Edits(_) | SaveRequest::Draft(_) | SaveRequest::Deletes(_) => access.edit_refusal(),
        SaveRequest::Insert(_) | SaveRequest::Import(..) => access.insert_refusal(),
        SaveRequest::Structure(..) => None,
    }
}

pub(crate) const TRANSACTION_BLOCKS_SAVE: &str = "Commit or roll back the open transaction first";

impl GridView {
    pub(crate) fn edits_changed(&mut self) {
        self.save.generation += 1;
        self.save.pending = None;
    }

    pub(crate) fn can_save_edits(&self, cx: &App) -> bool {
        self.is_writable() && self.grid(cx).source.editable()
    }

    pub(crate) fn can_change_table(&self, cx: &App) -> bool {
        self.is_writable() && self.grid(cx).source.table_mutable()
    }

    pub(crate) fn insert_operation_enabled(&self, cx: &App) -> bool {
        self.can_change_table(cx)
            && self
                .grid(cx)
                .source
                .operation_not_denied(bookie_gpui::source::WriteOperation::Insert)
    }

    pub(crate) fn delete_operation_enabled(&self, cx: &App) -> bool {
        self.can_change_table(cx)
            && self
                .grid(cx)
                .source
                .operation_not_denied(bookie_gpui::source::WriteOperation::Delete)
    }

    pub(crate) fn view_edit_refusal(&self, cx: &App) -> Option<String> {
        self.grid(cx).source.view_access().and_then(ViewAccess::edit_refusal)
    }

    fn pending_changes(&self, cx: &App) -> Vec<CellChange> {
        self.cell_edit(cx)
            .edits
            .iter()
            .map(|(&(row, column), cell)| CellChange {
                original_row: self.grid(cx).source.row(row),
                column,
                new_value: cell.clone(),
            })
            .collect()
    }

    pub(crate) fn save_session(&mut self, cx: &mut App) -> Option<Arc<LiveSession>> {
        if self.transaction_open() {
            self.status = TRANSACTION_BLOCKS_SAVE.into();
            return None;
        }
        let Some(live) = self.live.clone().filter(|_| self.can_change_table(cx)) else {
            self.status = self
                .view_edit_refusal(cx)
                .unwrap_or_else(|| "Saving needs a table from a saved connection that is not read-only".into());
            return None;
        };
        if self.save.in_flight() {
            self.status = "A save is already running or waiting for your review".into();
            return None;
        }
        if self.cell_edit(cx).active.is_some() {
            self.status = "Finish editing the cell first".into();
            return None;
        }
        Some(live)
    }

    pub(crate) fn request_save(&mut self, cx: &mut Context<Self>) {
        if self.form_open() {
            self.status = "Finish or cancel the open form first".into();
            return;
        }
        if self.cell_edit(cx).edits.is_empty() && self.is_writable() {
            self.status = "No changes to save".into();
            return;
        }
        if !self
            .grid(cx)
            .source
            .operation_not_denied(bookie_gpui::source::WriteOperation::Update)
        {
            self.status = "The current database role is not permitted to update this table".into();
            cx.notify();
            return;
        }
        let Some(live) = self.save_session(cx) else {
            return;
        };
        if self.draft_mode_active(cx) {
            self.queue_grid_edits(&live, cx);
            return;
        }
        let changes = self.pending_changes(cx);
        let count = changes.len();
        let labels = ReviewLabels {
            title: format!("Save {} to {}?", plural(count, "change", "changes"), live.driver_id),
            done: format!("Saved {}", plural(count, "change", "changes")),
            cancelled: "Canceled the save; the edits are still pending",
            review: format!("Review {}, then save or cancel", plural(count, "change", "changes")),
            confirm: "Save",
            destructive: false,
            note: None,
            reconnect: None,
        };
        self.prepare(live, SaveRequest::Edits(changes), labels, cx);
    }

    pub(crate) fn request_delete(&mut self, cx: &mut Context<Self>) {
        if self.form_open() {
            self.status = "Finish or cancel the open form first".into();
            return;
        }
        if self.grid(cx).compare.is_some() {
            self.status = "Leave compare mode before deleting rows".into();
            return;
        }
        let Some(live) = self.save_session(cx) else {
            return;
        };
        if !self
            .grid(cx)
            .source
            .operation_not_denied(bookie_gpui::source::WriteOperation::Delete)
        {
            self.status = "The current database role is not permitted to delete rows from this table".into();
            cx.notify();
            return;
        }
        let cursor_row = self.grid(cx).cell_cursor.map(|cursor| {
            let row = self.base(cx) + cursor.row as u64;
            bookie_gpui::selection::Selection {
                anchor: row,
                focus: row,
            }
        });
        let Some(selection) = self.grid(cx).selection.or(cursor_row) else {
            self.status = "Select the rows to delete first".into();
            return;
        };
        if !self.cell_edit(cx).edits.is_empty() {
            self.status = "Save or discard the pending edits before deleting rows".into();
            return;
        }
        if selection.count() > MAX_DELETE_ROWS {
            self.status = format!("Select at most {MAX_DELETE_ROWS} rows to delete at once");
            return;
        }
        let rows = self.selected_rows(selection, cx);
        let count = rows.len();
        let labels = ReviewLabels {
            title: format!(
                "Delete {} from {}?",
                plural(count, "row", "rows"),
                self.grid_table().name
            ),
            done: format!("Deleted {}", plural(count, "row", "rows")),
            cancelled: "Canceled the delete; no rows were deleted",
            review: format!(
                "Review the {} to delete, then delete or cancel",
                plural(count, "row", "rows")
            ),
            confirm: "Delete",
            destructive: true,
            note: Some("Rows that depend on these (foreign keys, triggers) may be affected too"),
            reconnect: None,
        };
        self.prepare(live, SaveRequest::Deletes(rows), labels, cx);
    }

    pub(crate) fn prepare(
        &mut self,
        live: Arc<LiveSession>,
        request: SaveRequest,
        labels: ReviewLabels,
        cx: &mut Context<Self>,
    ) {
        if self.transaction_open() {
            self.status = TRANSACTION_BLOCKS_SAVE.into();
            return;
        }
        self.save.busy = true;
        let generation = self.save.generation;
        let table = self.grid_table().clone();
        let draft_id = match &request {
            SaveRequest::Draft(draft) => Some(draft.id),
            _ => None,
        };
        let grid_columns = match &request {
            SaveRequest::Draft(draft) => draft.columns.iter().map(|column| column.name.clone()).collect(),
            _ => self.column_names(cx),
        };
        let checks = match &request {
            SaveRequest::Draft(draft) => draft.checks(),
            SaveRequest::Edits(changes) => cell_checks(
                self.grid(cx).source.columns(),
                changes
                    .iter()
                    .map(|change| (&change.original_row[..], change.column, &change.new_value)),
            ),
            _ => Vec::new(),
        };
        self.status = "Preparing the changes…".into();
        cx.spawn(async move |this, cx| {
            let planned_table = table.clone();
            let planned = cx
                .background_executor()
                .spawn(async move {
                    let data_model = drivers_registry::default_registry()
                        .get(&live.driver_id)
                        .map(|driver| driver.capabilities().data_model);
                    let typed_model = data_model.filter(|model| {
                        matches!(
                            model,
                            bookie_core::DataModel::KeyValue | bookie_core::DataModel::Document
                        )
                    });
                    if let SaveRequest::Import(file, choices) = &request
                        && let Some(data_model) = typed_model
                    {
                        if live.writable.is_none() {
                            return Err("Import needs a writable saved connection".into());
                        }
                        let database = match data_model {
                            bookie_core::DataModel::KeyValue => table.name.clone(),
                            bookie_core::DataModel::Document => table
                                .schema
                                .clone()
                                .ok_or_else(|| "The document database target is unavailable".to_string())?,
                            bookie_core::DataModel::Relational => {
                                return Err("Typed imports require a document or key/value database".into());
                            }
                        };
                        let file = bookie_core::user_path::expand_tilde(file);
                        let typed =
                            crate::transfer::typed_import::plan(&file, data_model, &database, &table.name, choices)?;
                        let rows = typed.rows();
                        let preview = format!(
                            "{}\n\n{}",
                            bookie_gpui::counts::count_noun(u64::try_from(rows).unwrap_or(u64::MAX), "row", "rows"),
                            typed.preview()
                        );
                        return Ok((
                            CellSavePlan {
                                statements: Vec::new(),
                                expect_one: Vec::new(),
                                preview,
                            },
                            None,
                            Some(typed),
                            bookie_app_services::write_capabilities::TableWriteIntent::Other,
                        ));
                    }
                    let (columns, access) = live.edit_columns(&table)?;
                    if let Some(refusal) = view_refusal(&request, &access) {
                        return Err(refusal);
                    }
                    let capability_read = live
                        .table_write_capabilities_controlled(&table, &tokio_util::sync::CancellationToken::new());
                    let write_capabilities = capability_read
                        .as_ref()
                        .cloned()
                        .unwrap_or_else(|_| bookie_core::ObjectWriteCapabilities::unknown());
                    let target = SaveTarget {
                        driver_id: &live.driver_id,
                        schema: table.schema.as_deref(),
                        table: &table.name,
                        columns: &columns,
                    };
                    use bookie_app_services::write_capabilities::TableWriteIntent;
                    let planned = match request {
                        SaveRequest::Edits(changes) => {
                            let columns = changes
                                .iter()
                                .filter_map(|change| grid_columns.get(change.column).cloned())
                                .collect();
                            plan_cell_saves(target, &grid_columns, &changes)
                                .map(|plan| (plan, TableWriteIntent::Update { columns }))
                                .map_err(|error| error.to_string())
                        }
                        SaveRequest::Draft(draft) => {
                            draft.validate_columns(&columns)?;
                            let columns = draft
                                .changes
                                .iter()
                                .filter_map(|change| grid_columns.get(change.column).cloned())
                                .collect();
                            plan_cell_saves(target, &grid_columns, &draft.changes)
                                .map(|plan| (plan, TableWriteIntent::Update { columns }))
                                .map_err(|error| error.to_string())
                        }
                        SaveRequest::Deletes(rows) => {
                            plan_row_deletes(target, &grid_columns, &rows)
                                .map(|plan| (plan, TableWriteIntent::Delete))
                                .map_err(|error| error.to_string())
                        }
                        SaveRequest::Insert(named) => {
                            let driver = drivers_registry::default_registry()
                                .get(&live.driver_id)
                                .ok_or_else(|| "The database driver is unavailable".to_string())?;
                            let hooks = bookie_app_services::value_input::ParseHooks::new(
                                driver.capabilities().enum_input_style,
                                driver.value_input_capabilities(),
                            );
                            let columns = named
                                .iter()
                                .filter(|(_, text)| text.as_deref() != Some(""))
                                .map(|(name, _)| name.clone())
                                .collect();
                            plan_row_insert_named(target, &named, &hooks)
                                .map(|plan| (plan, TableWriteIntent::Insert { columns }))
                                .map_err(|error| error.to_string())
                        }
                        SaveRequest::Import(file, choices) => {
                            plan_file_import(target, &live.driver_id, &file, &choices).map(|(plan, columns)| {
                                (plan, TableWriteIntent::Insert { columns })
                            })
                        }
                        SaveRequest::Structure(kind, text) => {
                            let structure = if kind.needs_structure() {
                                live.table_structure(&table)?
                            } else {
                                Default::default()
                            };
                            plan_structure(target, kind, &text, &structure)
                                .map(|plan| (plan, TableWriteIntent::Other))
                        }
                    };
                    let (mut plan, intent) = planned?;
                    bookie_app_services::write_capabilities::validate_intent(&write_capabilities, &intent)
                        .map_err(|error| error.to_string())?;
                    let capability = match &intent {
                        TableWriteIntent::Insert { .. } => Some(&write_capabilities.insert),
                        TableWriteIntent::Update { .. } => Some(&write_capabilities.update),
                        TableWriteIntent::Delete => Some(&write_capabilities.delete),
                        TableWriteIntent::Other => None,
                    };
                    if capability_read.is_err()
                        || capability.is_some_and(|capability| {
                            matches!(capability, bookie_core::WriteCapability::Unknown)
                        })
                    {
                        plan.preview.push_str(
                            "\n\nServer write permission is unverified. PolicyGuard and the database will decide when the write is applied.",
                        );
                    }
                    Ok((plan, None, None, intent))
                })
                .await;
            this.update(cx, |this, cx| {
                this.receive_plan(planned, labels, (generation, planned_table), checks, draft_id, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn prepare_diagram_ddl(
        &mut self,
        live: Arc<LiveSession>,
        table: bookie_core::TableInfo,
        kind: crate::diagram_ddl::DiagramDdlKind,
        drafts: Vec<bookie_core::sql_ddl::DraftColumn>,
        labels: ReviewLabels,
        cx: &mut Context<Self>,
    ) {
        self.prepare_diagram(
            live,
            table,
            labels,
            move |live, target| {
                let driver_id = live.driver_id.as_str();
                let schema = target.schema.as_deref();
                let (planned, columns) = if let crate::diagram_ddl::DiagramDdlKind::CreateTable { comment } = kind {
                    (
                        plan_create_table(driver_id, schema, &target.name, drafts, comment.as_deref()),
                        None,
                    )
                } else {
                    let columns = live.diagram_columns(target)?;
                    let existing = SaveTarget {
                        driver_id,
                        schema,
                        table: &target.name,
                        columns: &columns,
                    };
                    (plan_add_columns(existing, drafts), Some(columns))
                };
                let planned = planned.map_err(|error| error.to_string())?;
                let plan = CellSavePlan {
                    preview: planned.preview,
                    statements: planned.statements,
                    expect_one: Vec::new(),
                };
                Ok((
                    (
                        plan,
                        None,
                        None,
                        bookie_app_services::write_capabilities::TableWriteIntent::Other,
                    ),
                    columns,
                ))
            },
            cx,
        );
    }

    pub(crate) fn review_diagram_foreign_key(
        &mut self,
        table: bookie_core::TableInfo,
        key: bookie_core::ForeignKeyInfo,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = self.live.clone().filter(|live| live.writable.is_some()) else {
            self.status = "Adding a relationship needs a writable saved connection".into();
            cx.notify();
            return;
        };
        if !matches!(self.tabs.current(), Tab::Diagram)
            || self.transaction_open()
            || self.save.busy
            || self.save.pending.is_some()
            || self.form_open()
        {
            self.status = "Finish the open transaction or form before reviewing a relationship".into();
            cx.notify();
            return;
        }
        let name = self.table_name_for_display(&table);
        let labels = ReviewLabels {
            title: format!("Add foreign key {} on {name}?", key.name),
            done: format!("Added foreign key {} on {name}", key.name),
            cancelled: "Canceled the change; no database changes were made",
            review: "Review the relationship change, then apply or cancel".into(),
            confirm: "Add foreign key",
            destructive: false,
            note: Some("The database checks existing rows and may block writes while validating the new constraint."),
            reconnect: None,
        };
        self.prepare_diagram(
            live,
            table,
            labels,
            move |live, target| {
                let source_columns = live.diagram_columns(target)?;
                prepare_diagram_foreign_key(live, target, source_columns, key).map(|plan| (plan, None))
            },
            cx,
        );
    }

    fn prepare_diagram(
        &mut self,
        live: Arc<LiveSession>,
        table: bookie_core::TableInfo,
        labels: ReviewLabels,
        plan: impl FnOnce(
            &LiveSession,
            &bookie_core::TableInfo,
        ) -> Result<(PreparedSave, Option<Vec<bookie_core::ColumnInfo>>), String>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) {
        let generation = self.save.generation;
        let revision = self.search.diagram.request.generation;
        self.save.busy = true;
        self.status = "Preparing the schema changes…".into();
        cx.spawn(async move |this, cx| {
            let target = table.clone();
            let session = live.clone();
            let result = cx
                .background_executor()
                .spawn(async move { plan(&session, &target) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.search.diagram.request.generation != revision
                    || !matches!(this.tabs.current(), Tab::Diagram)
                    || this.live.as_ref().is_none_or(|current| !Arc::ptr_eq(current, &live))
                {
                    this.save.busy = false;
                    this.status = "The diagram changed while preparing the review".into();
                } else {
                    let (plan, columns) = match result {
                        Ok((plan, columns)) => (Ok(plan), columns),
                        Err(error) => (Err(error), None),
                    };
                    this.receive_plan(plan, labels, (generation, table), Vec::new(), None, cx);
                    if let Some(pending) = &mut this.save.pending {
                        pending.diagram = Some((revision, columns));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn receive_plan(
        &mut self,
        planned: Result<PreparedSave, String>,
        labels: ReviewLabels,
        (generation, table): (u64, bookie_core::TableInfo),
        checks: Vec<CellCheck>,
        draft: Option<uuid::Uuid>,
        cx: &mut App,
    ) {
        self.save.busy = false;
        if self.save.generation != generation {
            self.status = "The edits changed while the changes were prepared; try again".into();
            return;
        }
        match planned {
            Ok((plan, _, None, _)) if plan.statements.is_empty() => {
                self.remove_grid_draft(draft);
                self.update_cell_edit(cx, |edit| edit.edits.clear());
                self.reset_edit_history(cx);
                self.status = "Nothing changed, so there is nothing to save".into();
            }
            Ok((plan, relationship, typed_import, write_intent)) => {
                let count = typed_import
                    .as_ref()
                    .map_or(plan.statements.len(), crate::transfer::typed_import::TypedImport::rows);
                let rows = bookie_gpui::counts::count_noun(count as u64, "row", "rows");
                self.status = labels.review;
                self.save.pending = Some(PendingSave {
                    relationship,
                    draft,
                    diagram: None,
                    plan,
                    typed_import,
                    write_intent,
                    title: labels.title.replace("{rows}", &rows),
                    done: labels.done.replace("{rows}", &rows),
                    cancelled: labels.cancelled,
                    confirm: labels.confirm,
                    destructive: labels.destructive,
                    note: labels.note,
                    reconnect: labels.reconnect,
                    generation,
                    table,
                    checks,
                });
            }
            Err(message) => {
                if self.import.open {
                    self.import.error = Some(message.clone());
                }
                self.status = format!("Cannot save: {message}");
                self.notices
                    .push(self.status.clone(), crate::notifications::NoticeKind::Error);
            }
        }
    }

    fn show_banner(&mut self, text: String, is_error: bool, cx: &mut Context<Self>) {
        let kind = if is_error {
            crate::notifications::NoticeKind::Error
        } else {
            crate::notifications::NoticeKind::Success
        };
        self.notices.push(text.clone(), kind);
        self.save.banner_serial += 1;
        let serial = self.save.banner_serial;
        self.save.banner = Some((text, is_error));
        if is_error {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.save.banner_serial == serial {
                    this.save.banner = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn report_save_check(&mut self, checked: Option<SaveCheck>, done: String, foreground: bool) {
        let Some(checked) = checked else {
            if foreground {
                self.status = done;
            }
            return;
        };
        if let Some(warning) = warning(&checked) {
            let text = format!("{done}. {warning}");
            if foreground {
                self.status = text.clone();
            }
            self.warn_save_check(text);
        } else if foreground {
            self.status = format!("{done}, verified by re-reading the rows");
        }
    }

    pub(crate) fn warn_save_check(&mut self, text: String) {
        self.save.banner_serial += 1;
        self.save.banner = Some((text.clone(), true));
        self.notices.push(text, crate::notifications::NoticeKind::Error);
    }

    pub(crate) fn cancel_save(&mut self, cx: &mut Context<Self>) {
        if let Some(cancellation) = &self.save.cancellation {
            cancellation.cancel();
            self.status = "Stopping the write; checking whether it was applied…".into();
            cx.notify();
            return;
        }
        if let Some(pending) = self.save.pending.take() {
            self.status = pending.cancelled.into();
            cx.notify();
        }
    }

    pub(crate) fn confirm_save(&mut self, cx: &mut Context<Self>) {
        if self.transaction_open() {
            self.status = TRANSACTION_BLOCKS_SAVE.into();
            cx.notify();
            return;
        }
        let (Some(pending), Some(live)) = (self.save.pending.take(), self.live.clone()) else {
            return;
        };
        let Some(connection_id) = live.writable else {
            return;
        };
        let target_current = match &pending.diagram {
            Some((revision, _)) => {
                matches!(self.tabs.current(), Tab::Diagram) && *revision == self.search.diagram.request.generation
            }
            None => {
                pending.table == *self.grid_table()
                    && matches!(self.tabs.current(), Tab::Table(table) if *table == pending.table)
            }
        };
        let draft = pending.draft.and_then(|id| self.grid_draft(id)).cloned();
        let draft_current = pending.draft.is_none() || draft.as_ref().is_some_and(|draft| draft.matches_session(&live));
        if self.save.busy || pending.generation != self.save.generation || !target_current || !draft_current {
            self.status = format!(
                "The table or the edits changed since the review; {}",
                self.save_hint("review again")
            );
            cx.notify();
            return;
        }
        self.save.busy = true;
        self.save.active_generation = Some(pending.generation);
        let cancellation = tokio_util::sync::CancellationToken::new();
        self.save.applying_draft = pending.draft;
        self.save.reconnect_after = pending.reconnect.clone();
        self.save.checks = pending.checks;
        self.status = "Saving…".into();
        let write = self
            .save
            .write
            .as_ref()
            .filter(|(id, _)| *id == connection_id)
            .map(|(_, write)| write.clone());
        let approvals = self.approval.tx.clone();
        let host_key = Arc::new(bookie_app_services::ssh_prompt::ChannelSshPrompter::new(
            self.host_key.tx.clone(),
        ));
        let opened_with = live.stamp.clone();
        let done = pending.done;
        let generation = pending.generation;
        self.save.refresh_diagram = pending.diagram.as_ref().map(|(_, columns)| {
            if columns.is_none() && pending.relationship.is_none() {
                pending.table.schema.clone()
            } else {
                self.search.diagram.scope.clone()
            }
        });
        let diagram_columns = pending.diagram.and_then(|(_, columns)| columns);
        let table = pending.table;
        let table_for_reload = table.clone();
        let relationship = pending.relationship;
        let (statements, expect_one) = (pending.plan.statements, pending.plan.expect_one);
        let typed_import = pending.typed_import;
        let write_intent = pending.write_intent;
        self.save.cancellation = typed_import.as_ref().map(|_| cancellation.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let write = write.filter(|write| {
                        (draft.is_none() || write.matches_opened_profile(opened_with.as_deref()))
                            && write.is_current().unwrap_or(false)
                    });
                    let write = match write {
                        Some(write) => write,
                        None if draft.is_some() && opened_with.is_none() => {
                            return Err("The draft's connection identity could not be verified. Reopen the connection before editing again".into());
                        }
                        None => Arc::new(WriteSession::open_saved(
                            connection_id,
                            approvals,
                            opened_with.as_deref(),
                            Some(host_key),
                        )?),
                    };
                    let precheck = relationship
                        .map_or(Ok(()), |review| review.verify(&live))
                        .and_then(|()| {
                            if let Some(draft) = draft {
                                let (columns, access) = live.edit_columns(&table)?;
                                if let Some(refusal) = access.edit_refusal() {
                                    return Err(refusal);
                                }
                                draft.validate_columns(&columns)?;
                            }
                            if let Some(columns) = diagram_columns
                                && live.diagram_columns(&table)? != columns
                            {
                                return Err(
                                    "The table changed since review. Refresh the diagram and review again".into()
                                );
                            }
                            Ok(())
                        });
                    let applied = match precheck {
                        Ok(()) => {
                            match typed_import {
                                Some(crate::transfer::typed_import::TypedImport::Documents { database, collection, rows }) => {
                                    write.import_documents(database, collection, rows, cancellation.clone()).await.map(|count| bookie_core::TransactionExecResult { rows_affected: vec![count], messages: Default::default() })
                                }
                                Some(crate::transfer::typed_import::TypedImport::Redis { database, items }) => {
                                    write.import_key_values(database, items, cancellation.clone()).await.map(|count| bookie_core::TransactionExecResult { rows_affected: vec![count], messages: Default::default() })
                                }
                                None => write.apply(&table, &write_intent, &statements, &expect_one, &cancellation),
                            }
                        }
                        Err(message) => Err(SaveFailure {
                            message,
                            outcome_unknown: false,
                        }),
                    };
                    Ok::<_, String>((write, applied))
                })
                .await;
            this.update(cx, |this, cx| {
                this.finish_save((connection_id, table_for_reload), generation, done, result, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn reload_after_save_or_reconnect(
        &mut self,
        (connection_id, saved_table): (uuid::Uuid, bookie_core::TableInfo),
        text: String,
        reconnect: Option<bookie_core::TableInfo>,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = self.live.as_ref() {
            live.forget_columns();
        }
        if let Some(table) = reconnect {
            self.status = text;
            let diagram = self.save.refresh_diagram.take();
            self.search.diagram.ddl = None;
            self.save.diagram_after_reconnect = diagram.filter(|_| matches!(self.tabs.current(), Tab::Diagram));
            let origin = self
                .search
                .origin
                .clone()
                .unwrap_or_else(|| bookie_gpui::live::Origin::Saved(connection_id.to_string()));
            self.connect_preferring(origin, Some(table), cx);
        } else if let Some(scope) = self.save.refresh_diagram.take() {
            self.status = text;
            self.search.diagram.ddl = None;
            if matches!(self.tabs.current(), Tab::Diagram) {
                self.load_schema_diagram(scope, cx);
            } else {
                self.reset_diagram();
            }
        } else {
            self.reload_after_save(saved_table, text, cx);
        }
    }

    pub(crate) fn finish_save(
        &mut self,
        (connection_id, saved_table): (uuid::Uuid, bookie_core::TableInfo),
        generation: u64,
        done: String,
        result: SaveOutcome,
        cx: &mut Context<Self>,
    ) {
        if self.save.generation != generation {
            if self.save.active_generation == Some(generation) {
                self.save.active_generation = None;
                self.save.cancellation = None;
                self.save.busy = false;
                self.save.applying_draft = None;
                self.save.checks.clear();
            }
            return;
        }
        if self.save.active_generation.is_some_and(|active| active != generation) {
            return;
        }
        self.save.active_generation = None;
        self.save.cancellation = None;
        let reconnect = self.save.reconnect_after.take();
        let draft = self.save.applying_draft.take();
        let (write, applied) = match result {
            Ok(done) => done,
            Err(message) => {
                self.save.busy = false;
                self.save.checks.clear();
                self.save.refresh_diagram = None;
                self.status = format!("Could not open a connection for saving: {message}");
                self.show_banner(self.status.clone(), true, cx);
                return;
            }
        };
        self.save.write = applied.is_ok().then_some((connection_id, write));
        match applied {
            Ok(result) => {
                self.panel.messages.server_messages(&result.messages);
                self.remove_grid_draft(draft);
                self.save.busy = false;
                self.close_insert_form();
                self.close_import_bar();
                self.close_structure_bar();
                self.show_banner(done.clone(), false, cx);
                self.reload_after_save_or_reconnect((connection_id, saved_table), done, reconnect, cx);
            }
            Err(failure) if failure.outcome_unknown => {
                self.remove_grid_draft(draft);
                let text = format!(
                    "The save may or may not have been applied ({}). The table was reloaded; check the data before saving again. If writes stay blocked, use Resolve outcome in its notification.",
                    failure.message
                );
                self.save.busy = false;
                self.save.checks.clear();
                self.save.banner_serial += 1;
                self.save.banner = Some((text.clone(), true));
                self.push_notice(text.clone(), crate::notifications::NoticeKind::UnknownOutcome, cx);
                self.reload_after_save_or_reconnect((connection_id, saved_table), text, reconnect, cx);
            }
            Err(failure) => {
                self.save.busy = false;
                self.save.checks.clear();
                self.save.refresh_diagram = None;
                self.status = format!("Could not save: {}", with_resolve_hint(&failure.message));
                self.show_banner(self.status.clone(), true, cx);
            }
        }
    }

    pub(crate) fn pending_marker(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let count = self.cell_edit(cx).edits.len();
        if count == 0 || self.grid(cx).compare.is_some() || self.save.in_flight() {
            return None;
        }
        let can_save = self.can_save_edits(cx);
        let (save_label, save_tip) = if self.draft_mode_active(cx) {
            ("Queue draft", "Keep these edits in the cross-tab review queue")
        } else {
            ("Save", "Review the statements, then save or cancel")
        };
        let (label, explanation) = if can_save {
            (
                format!("{count} pending"),
                "Changes not saved to the database yet".to_owned(),
            )
        } else {
            (
                format!("{count} view only"),
                self.view_edit_refusal(cx)
                    .unwrap_or_else(|| "Edits in this view only; nothing is saved".into()),
            )
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .debug_selector(|| "pending-edits-marker".into())
                .child(
                    div()
                        .id("pending-edits-count")
                        .whitespace_nowrap()
                        .text_color(rgb(theme.warning))
                        .tooltip(tip(explanation))
                        .child(label),
                )
                .when(can_save, |marker| {
                    marker.child(
                        compact_button(ButtonKind::Ghost, "save-pending-edits", save_label, theme)
                            .debug_selector(|| "save-pending-edits".into())
                            .tooltip(save_tip)
                            .on_click(cx.listener(|this, _, _, cx| this.request_save(cx))),
                    )
                })
                .child(
                    compact_button(ButtonKind::Ghost, "discard-pending-edits", "Discard", theme)
                        .debug_selector(|| "discard-pending-edits".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.discard_view_edits(cx);
                            cx.notify();
                        })),
                ),
        )
    }

    pub(crate) fn save_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.save.busy && self.save.cancellation.is_some() {
            return Some(
                task_bar_frame(theme)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(task_title("Applying changes…"))
                    .child(
                        button(ButtonKind::Ghost, "cancel-save", "Stop", theme)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_save(cx))),
                    ),
            );
        }
        let pending = self.save.pending.as_ref()?;
        let shown_preview = self
            .privacy_text(&pending.plan.preview, "The SQL is hidden while privacy mode is on.")
            .to_owned();
        let confirm_tip = if pending.typed_import.is_some() {
            "Write the reviewed rows to the selected database target"
        } else {
            "Run these statements in one transaction"
        };
        Some(
            task_bar_frame(theme)
                .flex_col()
                .items_stretch()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(task_title(pending.title.clone())),
                )
                .children(pending.note.map(|note| div().caption().muted_text(theme).child(note)))
                .child(sql_preview(
                    "save-preview",
                    shown_preview.clone(),
                    size::SAVE_PREVIEW_MAX_HEIGHT,
                    theme,
                ))
                .children(preview_overflows(&shown_preview).then(|| {
                    div()
                        .debug_selector(|| "save-preview-more".into())
                        .caption()
                        .muted_text(theme)
                        .child(format!(
                            "{} lines; scroll the preview for the rest",
                            shown_preview.lines().count()
                        ))
                }))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            button(ButtonKind::Ghost, "cancel-save", "Cancel", theme)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_save(cx))),
                        )
                        .child(
                            button(
                                confirm_kind(pending.destructive),
                                "confirm-save",
                                pending.confirm,
                                theme,
                            )
                            .tooltip(confirm_tip)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_save(cx))),
                        ),
                ),
        )
    }
}

pub(crate) fn confirm_kind(destructive: bool) -> ButtonKind {
    if destructive {
        ButtonKind::Destructive
    } else {
        ButtonKind::Primary
    }
}

fn preview_overflows(preview: &str) -> bool {
    preview.lines().count() as f32 * size::SAVE_PREVIEW_LINE_HEIGHT > size::SAVE_PREVIEW_MAX_HEIGHT
}

fn prepare_diagram_foreign_key(
    live: &LiveSession,
    source: &bookie_core::TableInfo,
    source_columns: Vec<bookie_core::ColumnInfo>,
    key: bookie_core::ForeignKeyInfo,
) -> Result<PreparedSave, String> {
    let target = bookie_core::TableInfo {
        schema: key.ref_schema.clone(),
        name: key.ref_table.clone(),
    };
    let target_columns = live.diagram_columns(&target)?;
    let target_spec = SaveTarget {
        driver_id: &live.driver_id,
        schema: source.schema.as_deref(),
        table: &source.name,
        columns: &source_columns,
    };
    let plan = bookie_app_services::structure_change_plan::plan_foreign_key(target_spec, key, &target_columns)
        .map_err(|error| error.to_string())?;
    Ok((
        CellSavePlan {
            statements: plan.statements,
            expect_one: Vec::new(),
            preview: plan.preview,
        },
        Some(ForeignKeyReview {
            source: source.clone(),
            target,
            source_columns,
            target_columns,
        }),
        None,
        bookie_app_services::write_capabilities::TableWriteIntent::Other,
    ))
}

fn plan_structure(
    target: SaveTarget<'_>,
    kind: bookie_app_services::structure_change_plan::StructureChangeKind,
    text: &str,
    structure: &bookie_app_services::read_session::TableStructure,
) -> Result<CellSavePlan, String> {
    let plan = bookie_app_services::structure_change_plan::plan_structure_change(target, kind, text, structure)
        .map_err(|error| error.to_string())?;
    Ok(CellSavePlan {
        statements: plan.statements,
        expect_one: Vec::new(),
        preview: plan.preview,
    })
}

pub(crate) fn with_resolve_hint(message: &str) -> String {
    if message.contains("governed writes are disabled") {
        format!(
            "{message}. If a write's result is unknown, decide it with 'Resolve unknown write outcome…' in the command palette"
        )
    } else {
        message.to_string()
    }
}

fn plan_file_import(
    target: SaveTarget<'_>,
    driver_id: &str,
    file: &std::path::Path,
    choices: &bookie_app_services::csv_import_plan::ImportChoices,
) -> Result<(CellSavePlan, Vec<String>), String> {
    let capabilities = drivers_registry::default_registry()
        .get(driver_id)
        .map(|driver| driver.capabilities())
        .unwrap_or_default();
    let file = bookie_core::user_path::expand_tilde(file);
    let plan = plan_csv_import(target, capabilities, &file, crate::import_ui::IMPORT_ROW_CAP, choices)
        .map_err(|error| error.to_string())?;
    let cut = if plan.truncated {
        format!(" (the file has more; only the first {} are imported)", plan.rows)
    } else {
        String::new()
    };
    let filled = if plan.filled_by_database.is_empty() {
        String::new()
    } else {
        format!(
            "\nNot imported, the database fills them: {}",
            plan.filled_by_database.join(", ")
        )
    };
    let too_big = if plan.approvable {
        String::new()
    } else {
        "\nToo large to approve: if this connection asks for approval, it will be refused. Import fewer rows.\n"
            .to_string()
    };
    let ignored = if plan.ignored_fields.is_empty() {
        String::new()
    } else {
        format!(
            "\nIgnored fields with no matching column: {}",
            plan.ignored_fields.join(", ")
        )
    };
    let preview = format!(
        "{} from the file{cut}\nColumns: {}{ignored}{filled}{too_big}\n\n{}",
        bookie_gpui::counts::count_noun(plan.rows as u64, "row", "rows"),
        plan.imported_columns.join(", "),
        plan.preview
    );
    Ok((
        CellSavePlan {
            statements: plan.statements,
            expect_one: Vec::new(),
            preview,
        },
        plan.imported_columns,
    ))
}

#[cfg(test)]
mod preview_tests {
    use super::preview_overflows;

    #[test]
    fn a_short_preview_needs_no_scroll_cue_and_a_long_one_does() {
        assert!(!preview_overflows("UPDATE t SET a = ? WHERE id = ?"));
        let long = (0..12).map(|n| format!("{n}: value")).collect::<Vec<_>>().join("\n");
        assert!(preview_overflows(&long));
    }
}
