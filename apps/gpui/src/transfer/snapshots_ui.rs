use bookie_app_services::database_snapshots::{
    DatabaseSnapshotIntent, DatabaseSnapshotRecoveryReport, SnapshotIntentOperation, SnapshotRecoveryPhase,
    SnapshotRecoveryResolution,
};
use bookie_app_services::read_session_store::{DatabaseSnapshotJob, DatabaseSnapshotJobResult};
use bookie_core::DatabaseSnapshotObjectKind;
use bookie_core::DatabaseSnapshotRestoreMode;
use bookie_gpui::theme::Tokens as _;
use bookie_gpui::theme::{Theme, size};
use gpui::{Context, Div, Entity, Stateful, div, prelude::*, px, rgb};

use crate::surfaces::{ButtonKind, ListState, button, card, list_state, note, section_header, unavailable_button};
use crate::text_input::TextInput;
use crate::{GridView, ToolKind, Work};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SnapshotOperation {
    Create,
    Restore,
    Delete,
    Recover,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingSnapshotAction {
    operation: SnapshotOperation,
    name: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SnapshotRun {
    Listing,
    ReviewingRecovery,
    Creating,
    Restoring,
    Deleting,
    Recovering,
}

pub(crate) struct SnapshotPage {
    catalog: Option<bookie_app_services::database_snapshots::DatabaseSnapshotCatalog>,
    recovery: Option<DatabaseSnapshotRecoveryReport>,
    error: Option<String>,
    label: Entity<TextInput>,
    pending: Option<PendingSnapshotAction>,
    running: Option<SnapshotRun>,
    connection_key: Option<String>,
    recovery_profile: Option<(uuid::Uuid, String)>,
}

#[derive(Clone)]
struct SnapshotEntry {
    name: String,
    label: String,
    kind: DatabaseSnapshotObjectKind,
    created_at: Option<String>,
    estimated_size_bytes: Option<u64>,
    managed: bool,
}

impl SnapshotPage {
    pub(crate) fn new(cx: &mut Context<GridView>) -> Self {
        Self {
            catalog: None,
            recovery: None,
            error: None,
            label: cx.new(|cx| TextInput::new("Optional snapshot label", cx)),
            pending: None,
            running: None,
            connection_key: None,
            recovery_profile: None,
        }
    }

    fn busy(&self) -> bool {
        self.running.is_some()
    }
}

fn recovery_resolution_label(resolution: SnapshotRecoveryResolution) -> &'static str {
    match resolution {
        SnapshotRecoveryResolution::ClearedBeforeDispatch => "Cleared; no database action was dispatched",
        SnapshotRecoveryResolution::RecordedCreatedSnapshot => "Recorded the confirmed snapshot",
        SnapshotRecoveryResolution::RecordedDeletedSnapshot => "Recorded the confirmed deletion",
        SnapshotRecoveryResolution::RecordedRestoredSnapshot => "Recorded the confirmed restore",
        SnapshotRecoveryResolution::NeedsManualReview => "State is uncertain; do not retry this operation",
    }
}

fn snapshot_intent_operation(operation: SnapshotIntentOperation) -> &'static str {
    match operation {
        SnapshotIntentOperation::Create => "Create",
        SnapshotIntentOperation::Restore => "Restore",
        SnapshotIntentOperation::Delete => "Delete",
    }
}

fn snapshot_recovery_phase(phase: SnapshotRecoveryPhase) -> &'static str {
    match phase {
        SnapshotRecoveryPhase::IntentWritten => "Intent written; not dispatched",
        SnapshotRecoveryPhase::CreateDispatched => "Create dispatched",
        SnapshotRecoveryPhase::SnapshotCreated => "Snapshot created",
        SnapshotRecoveryPhase::StageDispatched => "Restore staging dispatched",
        SnapshotRecoveryPhase::StageCreated => "Restore staging created",
        SnapshotRecoveryPhase::StageVerified => "Restore staging verified",
        SnapshotRecoveryPhase::SafetyCopyDispatched => "Safety copy dispatched",
        SnapshotRecoveryPhase::PromotionDispatched => "Restore promotion dispatched",
        SnapshotRecoveryPhase::LiveDatabaseRenamed => "Live database renamed",
        SnapshotRecoveryPhase::TargetPromoted => "Restore target promoted",
        SnapshotRecoveryPhase::NativeRestoreDispatched => "Native restore dispatched",
        SnapshotRecoveryPhase::NativeRestoreCompleted => "Native restore completed",
        SnapshotRecoveryPhase::DeleteDispatched => "Delete dispatched",
        SnapshotRecoveryPhase::ServerObjectDeleted => "Server object deleted",
    }
}

fn object_presence(name: &str, objects: &[bookie_core::DatabaseSnapshotInfo]) -> String {
    objects
        .iter()
        .find(|object| object.name == name)
        .map_or_else(|| "not listed".into(), |object| format!("present ({:?})", object.kind))
}

fn snapshot_recovery_item_view(
    intent: &DatabaseSnapshotIntent,
    objects: &[bookie_core::DatabaseSnapshotInfo],
    resolution: Option<SnapshotRecoveryResolution>,
    theme: Theme,
) -> Div {
    let summary = format!(
        "{} · {}",
        snapshot_intent_operation(intent.operation),
        snapshot_recovery_phase(intent.phase)
    );
    let mut details = vec![resolution.map_or(summary.clone(), |resolution| {
        format!("{summary} · {}", recovery_resolution_label(resolution))
    })];
    details.push(format!(
        "Snapshot {}: {}",
        intent.snapshot_name,
        object_presence(&intent.snapshot_name, objects)
    ));
    for (label, name) in [
        ("Staging", intent.staging_name.as_deref()),
        ("Safety copy", intent.safety_copy_name.as_deref()),
    ] {
        if let Some(name) = name {
            details.push(format!("{label} {name}: {}", object_presence(name, objects)));
        }
    }
    div()
        .p_3()
        .rounded(px(theme.radius))
        .bg(rgb(theme.muted))
        .text_color(rgb(theme.warning))
        .child(details.join("\n"))
}

fn recovery_report_view(report: &DatabaseSnapshotRecoveryReport, theme: Theme) -> Stateful<Div> {
    let mut content = div()
        .id("snapshot-recovery-report")
        .debug_selector(|| "snapshot-recovery-report".into())
        .flex()
        .flex_col()
        .gap_2();
    if report.items.is_empty() {
        content = content.child(note("No interrupted snapshot operation is recorded.", theme));
    } else {
        for item in &report.items {
            content = content.child(snapshot_recovery_item_view(
                &item.intent,
                &item.server_objects,
                Some(item.resolution),
                theme,
            ));
        }
    }
    content
}

fn snapshot_recovery_details(
    report: Option<&DatabaseSnapshotRecoveryReport>,
    catalog: Option<&bookie_app_services::database_snapshots::DatabaseSnapshotCatalog>,
    theme: Theme,
) -> Div {
    let mut details = div().flex().flex_col().gap_2();
    if let Some(report) = report {
        details = details.child(recovery_report_view(report, theme));
    }
    if let Some(catalog) = catalog.filter(|catalog| !catalog.local.intents.is_empty()) {
        details = details.child(note(
            "An earlier operation is still recorded. Review its server state before retrying.",
            theme,
        ));
        for intent in &catalog.local.intents {
            details = details.child(snapshot_recovery_item_view(
                intent,
                &catalog.server_objects,
                None,
                theme,
            ));
        }
    }
    details
}

fn connection_key(session: &bookie_gpui::live::LiveSession) -> String {
    format!(
        "{}:{}",
        session.cache_identity(),
        session.stamp.as_deref().unwrap_or_default()
    )
}

fn saved_recovery_key(id: uuid::Uuid) -> String {
    format!("saved-recovery:{id}")
}

fn result_matches_active_connection(requested: &str, active: Option<&str>) -> bool {
    active == Some(requested)
}

fn snapshot_action_id(prefix: &'static str, name: &str) -> (&'static str, u64) {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    (prefix, hasher.finish())
}

fn label_value(typed: &str) -> Result<Option<String>, String> {
    let value = typed.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.len() > 256 || value.chars().any(char::is_control) {
        return Err("Use a label up to 256 bytes without control characters".into());
    }
    Ok(Some(value.to_owned()))
}

fn visible_entries(catalog: &bookie_app_services::database_snapshots::DatabaseSnapshotCatalog) -> Vec<SnapshotEntry> {
    let mut entries: Vec<_> = catalog
        .server_objects
        .iter()
        .filter(|object| {
            matches!(
                object.kind,
                DatabaseSnapshotObjectKind::Snapshot | DatabaseSnapshotObjectKind::SafetyCopy
            )
        })
        .map(|object| {
            let record = catalog
                .local
                .records
                .iter()
                .find(|record| record.name == object.name && record.kind == object.kind);
            SnapshotEntry {
                name: object.name.clone(),
                label: record
                    .and_then(|record| record.label.clone())
                    .unwrap_or_else(|| object.name.clone()),
                kind: object.kind,
                created_at: object.created_at.clone(),
                estimated_size_bytes: object.estimated_size_bytes,
                managed: record.is_some(),
            }
        })
        .collect();
    entries.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    entries
}

fn size_label(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn disabled_reason(
    catalog: &bookie_app_services::database_snapshots::DatabaseSnapshotCatalog,
    operation: SnapshotOperation,
    managed: bool,
    busy: bool,
) -> Option<String> {
    if busy {
        return Some("A database snapshot operation is already in progress".into());
    }
    if operation == SnapshotOperation::Recover {
        return catalog
            .local
            .intents
            .is_empty()
            .then(|| "No unfinished snapshot operation needs cleaning up".into());
    }
    if !catalog.local.intents.is_empty() {
        return Some("An unfinished snapshot operation needs recovery before another operation".into());
    }
    if !managed {
        return Some("This server object has no BookiE metadata and cannot be changed here".into());
    }
    if matches!(operation, SnapshotOperation::Create | SnapshotOperation::Restore)
        && (operation == SnapshotOperation::Create
            || catalog.restore_mode == DatabaseSnapshotRestoreMode::StagedWithSafetyCopy)
        && bookie_app_services::database_snapshots::available_snapshot_slots(&catalog.server_objects) == 0
    {
        return Some("The managed snapshot limit is reached; delete a snapshot or safety copy first".into());
    }
    let allowed = match operation {
        SnapshotOperation::Create => catalog.preflight.can_create,
        SnapshotOperation::Restore => catalog.preflight.can_restore,
        SnapshotOperation::Delete => catalog.preflight.can_delete,
        SnapshotOperation::Recover => true,
    };
    if allowed {
        None
    } else if catalog.preflight.unavailable_reasons.is_empty() {
        Some("The database server cannot perform this operation".into())
    } else {
        Some(catalog.preflight.unavailable_reasons.join("; "))
    }
}

fn restore_confirmation_body(database: &str, snapshot: &str, mode: DatabaseSnapshotRestoreMode) -> String {
    match mode {
        DatabaseSnapshotRestoreMode::StagedWithSafetyCopy => format!(
            "Replace {database} with snapshot {snapshot}? BookiE will keep the current database as a safety copy."
        ),
        DatabaseSnapshotRestoreMode::NativeDestructive => format!(
            "Revert {database} to snapshot {snapshot}? SQL Server overwrites the live database and permanently loses changes made after this snapshot. BookiE cannot make a safety copy for this operation. BookiE reapplies the saved owner if that server principal still exists; older snapshots leave the current owner unchanged. SQL Server requires this to be the database's only snapshot and may continue an interrupted revert after a server restart. Close other sessions and make a full backup first."
        ),
    }
}

fn catalog_restore_mode(
    catalog: Option<&bookie_app_services::database_snapshots::DatabaseSnapshotCatalog>,
) -> DatabaseSnapshotRestoreMode {
    catalog.map_or(DatabaseSnapshotRestoreMode::StagedWithSafetyCopy, |catalog| {
        catalog.restore_mode
    })
}

impl GridView {
    pub(crate) fn snapshot_confirmation_open(&self) -> bool {
        self.snapshot_page.pending.is_some()
    }

    pub(crate) fn invalidate_snapshot_state(&mut self) {
        self.snapshot_page.catalog = None;
        self.snapshot_page.recovery = None;
        self.snapshot_page.error = None;
        self.snapshot_page.pending = None;
        self.snapshot_page.running = None;
        self.snapshot_page.connection_key = None;
        self.snapshot_page.recovery_profile = None;
    }

    fn accept_snapshot_result(&mut self, requested: &str, cx: &mut Context<Self>) -> bool {
        self.snapshot_page.running = None;
        if self.saved_recovery_result_is_current(requested) {
            self.snapshot_page.connection_key = Some(requested.to_owned());
            return true;
        }
        let active = self
            .live
            .as_ref()
            .filter(|session| session.supports_database_snapshots())
            .map(|session| connection_key(session));
        if !result_matches_active_connection(requested, active.as_deref()) {
            self.snapshot_page.catalog = None;
            self.snapshot_page.recovery = None;
            self.snapshot_page.error = None;
            self.snapshot_page.connection_key = None;
            if self.tabs.current() == &crate::Tab::Snapshots {
                self.reload_snapshot_page(cx);
            }
            return false;
        }
        self.snapshot_page.connection_key = Some(requested.to_owned());
        true
    }

    fn saved_recovery_result_is_current(&self, requested: &str) -> bool {
        let Some((id, _)) = self.snapshot_page.recovery_profile.as_ref() else {
            return false;
        };
        let origin_matches = self.sidebar.failed_connect.as_ref().is_some_and(
            |(origin, _)| matches!(origin, bookie_gpui::live::Origin::Saved(value) if value == &id.to_string()),
        );
        self.live.is_none() && origin_matches && requested == saved_recovery_key(*id)
    }

    fn disconnected_recovery_profile(&self) -> Option<(uuid::Uuid, String)> {
        self.snapshot_page
            .recovery_profile
            .clone()
            .filter(|_| self.live.is_none())
    }

    pub(crate) fn review_saved_snapshot_profile(&mut self, id: uuid::Uuid, label: String, cx: &mut Context<Self>) {
        if self.snapshot_page.busy() {
            return;
        }
        let key = saved_recovery_key(id);
        self.snapshot_page.catalog = None;
        self.snapshot_page.recovery = None;
        self.snapshot_page.error = None;
        self.snapshot_page.pending = None;
        self.snapshot_page.connection_key = Some(key.clone());
        self.snapshot_page.recovery_profile = Some((id, label));
        self.snapshot_page.running = Some(SnapshotRun::ReviewingRecovery);
        self.tabs.open_snapshots();
        self.sync_grid_owner(cx);
        let prompter = std::sync::Arc::new(bookie_app_services::ssh_prompt::ChannelSshPrompter::new(
            self.host_key.tx.clone(),
        ));
        self.begin_background_with_context(
            Work::Tool(ToolKind::Snapshots),
            cx,
            move |cancel| {
                bookie_gpui::live::LiveSession::review_saved_snapshot_recovery_controlled(id, &cancel, Some(prompter))
            },
            move |this, result, cx| {
                if !this.accept_snapshot_result(&key, cx) {
                    return;
                }
                match result {
                    Ok(report) => this.snapshot_page.recovery = Some(report),
                    Err(error) => {
                        let error = this
                            .privacy_text(&error, "Could not review snapshot recovery")
                            .to_string();
                        this.snapshot_page.error = Some(error.clone());
                        this.push_notice(error, crate::notifications::NoticeKind::Error, cx);
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn snapshot_actions(&self) -> Vec<bookie_gpui::palette::Action> {
        self.live
            .as_ref()
            .filter(|session| session.supports_database_snapshots())
            .map(|_| {
                vec![bookie_gpui::palette::Action {
                    id: "manage-database-snapshots",
                    label: "Manage database snapshots".into(),
                    enabled: true,
                }]
            })
            .unwrap_or_default()
    }

    pub(crate) fn open_database_snapshots(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self
            .live
            .as_ref()
            .filter(|session| session.supports_database_snapshots())
        else {
            self.status = "Managed database snapshots are not available for this connection".into();
            cx.notify();
            return;
        };
        let key = connection_key(session);
        if self.snapshot_page.connection_key.as_deref() != Some(&key) {
            self.snapshot_page.catalog = None;
            self.snapshot_page.recovery = None;
            self.snapshot_page.error = None;
        }
        self.snapshot_page.connection_key = Some(key);
        self.tabs.open_snapshots();
        self.sync_grid_owner(cx);
        if self.tabs.current() == &crate::Tab::Snapshots {
            self.reload_snapshot_page(cx);
        }
    }

    pub(crate) fn reload_snapshot_page(&mut self, cx: &mut Context<Self>) {
        if self.snapshot_page.busy() {
            return;
        }
        let Some(session) = self
            .live
            .clone()
            .filter(|session| session.supports_database_snapshots())
        else {
            self.snapshot_page.catalog = None;
            self.snapshot_page.error = Some("Managed database snapshots are not available for this connection".into());
            cx.notify();
            return;
        };
        let key = connection_key(&session);
        self.snapshot_page.connection_key = Some(key.clone());
        self.snapshot_page.catalog = None;
        self.snapshot_page.error = None;
        self.snapshot_page.running = Some(SnapshotRun::Listing);
        self.begin_background_with_context(
            Work::Tool(ToolKind::Snapshots),
            cx,
            move |cancel| session.run_database_snapshot_job(DatabaseSnapshotJob::List, &cancel),
            move |this, result, cx| {
                if !this.accept_snapshot_result(&key, cx) {
                    return;
                }
                match result {
                    Ok(DatabaseSnapshotJobResult::Listed(catalog)) => {
                        this.snapshot_page.catalog = Some(catalog);
                    }
                    Ok(_) => {
                        this.snapshot_page.error = Some("The snapshot service returned an unexpected result".into())
                    }
                    Err(message) => {
                        let message = this
                            .privacy_text(&message, "Could not read database snapshots")
                            .to_string();
                        this.snapshot_page.error = Some(message.clone());
                        this.push_notice(message, crate::notifications::NoticeKind::Error, cx);
                    }
                }
            },
        );
    }

    fn start_snapshot_job(&mut self, job: DatabaseSnapshotJob, run: SnapshotRun, cx: &mut Context<Self>) {
        if self.snapshot_page.busy() {
            return;
        }
        let Some(session) = self
            .live
            .clone()
            .filter(|session| session.supports_database_snapshots())
        else {
            self.snapshot_page.error = Some("Managed database snapshots are not available for this connection".into());
            cx.notify();
            return;
        };
        let key = connection_key(&session);
        self.snapshot_page.connection_key = Some(key.clone());
        self.snapshot_page.catalog = None;
        if !matches!(&job, DatabaseSnapshotJob::ReviewRecovery) {
            self.snapshot_page.recovery = None;
        }
        self.snapshot_page.running = Some(run);
        self.snapshot_page.error = None;
        self.snapshot_page.pending = None;
        self.begin_background_with_context(
            Work::Tool(ToolKind::Snapshots),
            cx,
            move |cancel| session.run_database_snapshot_job(job, &cancel),
            move |this, result, cx| {
                if !this.accept_snapshot_result(&key, cx) {
                    return;
                }
                match result {
                    Ok(DatabaseSnapshotJobResult::Created(created)) => {
                        let label = created.record.label.as_deref().unwrap_or(&created.record.name);
                        this.report_success(format!("Created database snapshot {label}"));
                        this.snapshot_page
                            .label
                            .update(cx, |input, cx| input.set_content_quiet("", cx));
                        this.reload_snapshot_page(cx);
                    }
                    Ok(DatabaseSnapshotJobResult::Restored(restored)) => {
                        let safety = restored
                            .safety_copy
                            .map(|record| format!(" Live data was kept as {}.", record.name))
                            .unwrap_or_default();
                        let status = match restored.restore_mode {
                            DatabaseSnapshotRestoreMode::StagedWithSafetyCopy => {
                                format!("Restored database snapshot {}.{safety}", restored.snapshot_name)
                            }
                            DatabaseSnapshotRestoreMode::NativeDestructive => format!(
                                "Reverted the database to snapshot {}. Changes made after it were lost; BookiE made no safety copy.",
                                restored.snapshot_name
                            ),
                        };
                        this.report_success(status);
                        this.refresh_after_database_replaced(cx);
                    }
                    Ok(DatabaseSnapshotJobResult::Deleted(deleted)) => {
                        this.report_success(format!("Deleted database snapshot {}", deleted.object.name));
                        this.reload_snapshot_page(cx);
                    }
                    Ok(DatabaseSnapshotJobResult::Recovered) => {
                        this.report_success("Cleaned up the unfinished snapshot operation".into());
                        this.refresh_after_database_replaced(cx);
                    }
                    Ok(DatabaseSnapshotJobResult::RecoveryReviewed(report)) => {
                        this.snapshot_page.recovery = Some(report);
                        this.reload_snapshot_page(cx);
                    }
                    Ok(DatabaseSnapshotJobResult::Listed(catalog)) => this.snapshot_page.catalog = Some(catalog),
                    Err(message) => {
                        let message = this
                            .privacy_text(&message, "The database snapshot operation failed")
                            .to_string();
                        this.push_notice(message.clone(), crate::notifications::NoticeKind::Error, cx);
                        if run != SnapshotRun::Listing {
                            this.refresh_after_database_replaced(cx);
                        }
                        this.snapshot_page.error = Some(message);
                    }
                }
            },
        );
    }

    fn refresh_after_database_replaced(&mut self, cx: &mut Context<Self>) {
        if let Some(live) = self.live.clone() {
            self.refresh_editor_catalog(live, cx);
        }
        self.reload_snapshot_page(cx);
    }

    fn create_snapshot(&mut self, cx: &mut Context<Self>) {
        if self.snapshot_page.busy() {
            return;
        }
        let typed = self.snapshot_page.label.read(cx).content().to_string();
        match label_value(&typed) {
            Ok(label) => self.start_snapshot_job(DatabaseSnapshotJob::Create { label }, SnapshotRun::Creating, cx),
            Err(message) => {
                self.snapshot_page.error = Some(message);
                cx.notify();
            }
        }
    }

    fn ask_snapshot_action(&mut self, operation: SnapshotOperation, name: String, cx: &mut Context<Self>) {
        self.snapshot_page.pending = Some(PendingSnapshotAction { operation, name });
        cx.notify();
    }

    pub(crate) fn cancel_snapshot_confirmation(&mut self) {
        self.snapshot_page.pending = None;
    }

    pub(crate) fn confirm_snapshot_action(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.snapshot_page.pending.take() else {
            return;
        };
        let (job, run) = match pending.operation {
            SnapshotOperation::Create => return,
            SnapshotOperation::Restore => (
                DatabaseSnapshotJob::Restore { name: pending.name },
                SnapshotRun::Restoring,
            ),
            SnapshotOperation::Delete => (
                DatabaseSnapshotJob::Delete { name: pending.name },
                SnapshotRun::Deleting,
            ),
            SnapshotOperation::Recover => (DatabaseSnapshotJob::Recover, SnapshotRun::Recovering),
        };
        self.start_snapshot_job(job, run, cx);
    }

    fn cancel_snapshot_operation(&mut self, cx: &mut Context<Self>) {
        if let Some(ticket) = self.tool_jobs.get(&ToolKind::Snapshots) {
            ticket.cancel.cancel();
            self.status = "Cancellation requested for the snapshot operation".into();
            cx.notify();
        }
    }

    fn snapshot_page_task_action(
        &mut self,
        theme: Theme,
        cx: &mut Context<Self>,
        has_live_connection: bool,
        needs_recovery: bool,
        busy: bool,
        recovery_profile: Option<(uuid::Uuid, String)>,
    ) -> crate::surfaces::Button {
        if busy {
            if self
                .tool_jobs
                .get(&ToolKind::Snapshots)
                .is_some_and(|ticket| ticket.cancel.is_cancelled())
            {
                unavailable_button(
                    ButtonKind::Ghost,
                    "cancel-database-snapshot",
                    "Stopping…",
                    "Waiting for the database operation to stop",
                    theme,
                )
            } else {
                button(ButtonKind::Ghost, "cancel-database-snapshot", "Cancel", theme)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_snapshot_operation(cx)))
            }
        } else if let Some((id, label)) = recovery_profile {
            button(
                ButtonKind::Ghost,
                "review-saved-snapshot-recovery-again",
                "Review again",
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.review_saved_snapshot_profile(id, label.clone(), cx);
            }))
        } else if has_live_connection && needs_recovery {
            button(
                ButtonKind::Ghost,
                "review-database-snapshot-recovery",
                "Review recovery",
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.start_snapshot_job(DatabaseSnapshotJob::ReviewRecovery, SnapshotRun::ReviewingRecovery, cx)
            }))
        } else if has_live_connection {
            button(ButtonKind::Ghost, "refresh-database-snapshots", "Refresh", theme)
                .on_click(cx.listener(|this, _, _, cx| this.reload_snapshot_page(cx)))
        } else {
            unavailable_button(
                ButtonKind::Ghost,
                "refresh-database-snapshots",
                "Refresh",
                "Connect to a database that supports managed snapshots",
                theme,
            )
        }
    }

    fn snapshot_recovery_notice(
        &self,
        catalog: &bookie_app_services::database_snapshots::DatabaseSnapshotCatalog,
        busy: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let action = match disabled_reason(catalog, SnapshotOperation::Recover, true, busy) {
            Some(reason) => unavailable_button(
                ButtonKind::Primary,
                "recover-snapshot-operation",
                "Clean up",
                reason,
                theme,
            ),
            None => button(ButtonKind::Primary, "recover-snapshot-operation", "Clean up", theme).on_click(
                cx.listener(|this, _, _, cx| this.ask_snapshot_action(SnapshotOperation::Recover, String::new(), cx)),
            ),
        };
        div()
            .p_3()
            .rounded(px(theme.radius))
            .bg(rgb(theme.muted))
            .text_color(rgb(theme.warning))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child("An earlier snapshot operation is unfinished.")
            .child(div().child(action))
    }

    fn snapshot_entry(&self, entry: &SnapshotEntry, theme: Theme, cx: &mut Context<Self>) -> Div {
        let catalog = self.snapshot_page.catalog.as_ref();
        let restore_reason = catalog.and_then(|catalog| {
            disabled_reason(
                catalog,
                SnapshotOperation::Restore,
                entry.managed,
                self.snapshot_page.busy(),
            )
        });
        let delete_reason = catalog.and_then(|catalog| {
            disabled_reason(
                catalog,
                SnapshotOperation::Delete,
                entry.managed,
                self.snapshot_page.busy(),
            )
        });
        let restore =
            if let Some(reason) = restore_reason {
                unavailable_button(
                    ButtonKind::Ghost,
                    snapshot_action_id("restore-snapshot", &entry.name),
                    "Restore",
                    reason,
                    theme,
                )
            } else {
                let name = entry.name.clone();
                button(
                    ButtonKind::Ghost,
                    snapshot_action_id("restore-snapshot", &entry.name),
                    "Restore",
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.ask_snapshot_action(SnapshotOperation::Restore, name.clone(), cx)
                }))
            };
        let restore = div().child(restore);
        let delete =
            if let Some(reason) = delete_reason {
                unavailable_button(
                    ButtonKind::Destructive,
                    snapshot_action_id("delete-snapshot", &entry.name),
                    "Delete",
                    reason,
                    theme,
                )
            } else {
                let name = entry.name.clone();
                button(
                    ButtonKind::Destructive,
                    snapshot_action_id("delete-snapshot", &entry.name),
                    "Delete",
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.ask_snapshot_action(SnapshotOperation::Delete, name.clone(), cx)
                }))
            };
        let delete = div().child(delete);
        let kind = match entry.kind {
            DatabaseSnapshotObjectKind::Snapshot => "Snapshot",
            DatabaseSnapshotObjectKind::SafetyCopy => "Restore safety copy",
            DatabaseSnapshotObjectKind::Staging => "Staging",
        };
        let mut details = vec![kind.to_owned()];
        if let Some(created) = &entry.created_at {
            details.push(created.clone());
        }
        if let Some(size) = entry.estimated_size_bytes {
            details.push(size_label(size));
        }
        div()
            .flex()
            .items_center()
            .gap_3()
            .p_3()
            .border_b_1()
            .hairline(theme)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().truncate().child(entry.label.clone()))
                    .child(note(details.join(" · "), theme)),
            )
            .child(restore)
            .child(delete)
    }

    pub(crate) fn snapshot_confirmation(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let pending = self.snapshot_page.pending.as_ref()?;
        let database = self
            .snapshot_page
            .catalog
            .as_ref()
            .map(|catalog| catalog.preflight.identity.database_name.as_str())
            .unwrap_or("the connected database");
        let (title, body, label) = match pending.operation {
            SnapshotOperation::Restore => (
                "Restore database snapshot",
                restore_confirmation_body(
                    database,
                    &pending.name,
                    catalog_restore_mode(self.snapshot_page.catalog.as_ref()),
                ),
                "Restore",
            ),
            SnapshotOperation::Delete => (
                "Delete database snapshot",
                format!("Permanently delete snapshot {} from {database}?", pending.name),
                "Delete",
            ),
            SnapshotOperation::Recover => (
                "Clean up unfinished snapshot operation",
                format!(
                    "Clean up the unfinished snapshot operation on {database}? BookiE puts the database back under its own name if a restore stopped halfway and drops leftover staging copies. Make sure no other BookiE window is running a snapshot operation on it."
                ),
                "Clean up",
            ),
            SnapshotOperation::Create => return None,
        };
        Some(
            crate::surfaces::scrim(theme)
                .id("snapshot-confirm-scrim")
                .occlude()
                .child(
                    crate::surfaces::dialog_surface(size::CONNECTION_DIALOG_WIDTH, theme)
                        .id("snapshot-confirm-dialog")
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .px_4()
                                .pt_4()
                                .pb_2()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(div().px_4().pb_4().child(body))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .p_3()
                                .child(
                                    button(ButtonKind::Destructive, "confirm-snapshot-action", label, theme)
                                        .on_click(cx.listener(|this, _, _, cx| this.confirm_snapshot_action(cx))),
                                )
                                .child(
                                    button(ButtonKind::Ghost, "cancel-snapshot-action", "Cancel", theme).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.cancel_snapshot_confirmation();
                                            cx.notify();
                                        }),
                                    ),
                                ),
                        ),
                ),
        )
    }

    pub(crate) fn snapshot_page(&mut self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let recovery_profile = self.disconnected_recovery_profile();
        let key = self
            .live
            .as_ref()
            .filter(|session| session.supports_database_snapshots())
            .map(|session| connection_key(session));
        if key.is_some() && key != self.snapshot_page.connection_key && !self.snapshot_page.busy() {
            self.snapshot_page.recovery = None;
            self.reload_snapshot_page(cx);
        }
        let profile_key = recovery_profile.as_ref().map(|(id, _)| saved_recovery_key(*id));
        let profile_current = profile_key.is_some() && profile_key == self.snapshot_page.connection_key;
        let current = profile_current || (key.is_some() && key == self.snapshot_page.connection_key);
        let catalog = current.then(|| self.snapshot_page.catalog.clone()).flatten();
        let busy = self.snapshot_page.busy();
        let needs_recovery = catalog
            .as_ref()
            .is_some_and(|catalog| !catalog.local.intents.is_empty())
            || self.snapshot_page.error.is_some();
        let mut body = div().flex().flex_col().child(snapshot_recovery_details(
            self.snapshot_page.recovery.as_ref(),
            catalog.as_ref(),
            theme,
        ));
        if let Some((_, label)) = &recovery_profile {
            body = body.child(note(
                format!(
                    "Read-only recovery review for {label}. This checks recorded operation state and does not retry or repair database work."
                ),
                theme,
            ));
        }
        if let Some(catalog) = &catalog {
            let preflight = &catalog.preflight;
            let estimate = preflight
                .size_estimate_bytes
                .map(size_label)
                .unwrap_or_else(|| "not available".into());
            body = body.child(note(format!("Estimated database size: {estimate}"), theme));
            if !catalog.local.intents.is_empty() {
                body = body.child(self.snapshot_recovery_notice(catalog, busy, theme, cx));
            }
            if !preflight.unavailable_reasons.is_empty() {
                body = body.child(note(preflight.unavailable_reasons.join(" · "), theme));
            }
            let entries = visible_entries(catalog);
            if entries.is_empty() {
                body = body.child(list_state(
                    ListState::Empty("No managed snapshots for this database"),
                    theme,
                ));
            } else {
                body = body.child(
                    div()
                        .id("database-snapshot-list")
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .children(entries.iter().map(|entry| self.snapshot_entry(entry, theme, cx))),
                );
            }
        } else if busy {
            let message = match self.snapshot_page.running {
                Some(SnapshotRun::Listing) => "Loading database snapshots…",
                Some(SnapshotRun::ReviewingRecovery) => "Checking snapshot recovery…",
                Some(SnapshotRun::Creating) => "Creating database snapshot…",
                Some(SnapshotRun::Restoring) => "Restoring database snapshot…",
                Some(SnapshotRun::Deleting) => "Deleting database snapshot…",
                Some(SnapshotRun::Recovering) => "Cleaning up the unfinished snapshot operation…",
                None => "Loading database snapshots…",
            };
            body = body.child(list_state(ListState::Loading(message), theme));
        } else if let Some(error) = self.snapshot_page.error.as_deref() {
            body = body.child(
                div()
                    .id("snapshot-load-error-state")
                    .debug_selector(|| "snapshot-load-error-state".into())
                    .child(list_state(ListState::Failed(error), theme)),
            );
        } else if !profile_current || self.snapshot_page.recovery.is_none() {
            let message = if self.live.is_some() {
                "Managed snapshots are not available for this database"
            } else {
                "Open a supported database connection to manage snapshots"
            };
            body = body.child(list_state(ListState::Empty(message), theme));
        }
        let can_create = !profile_current
            && catalog
                .as_ref()
                .is_some_and(|catalog| disabled_reason(catalog, SnapshotOperation::Create, true, busy).is_none());
        let create = if can_create {
            button(ButtonKind::Primary, "create-database-snapshot", "Take snapshot", theme)
                .on_click(cx.listener(|this, _, _, cx| this.create_snapshot(cx)))
        } else {
            let reason = catalog.as_ref().map_or_else(
                || "Load snapshot information before creating a snapshot".to_owned(),
                |catalog| {
                    disabled_reason(catalog, SnapshotOperation::Create, true, busy)
                        .unwrap_or_else(|| "The database server cannot create a snapshot right now".into())
                },
            );
            unavailable_button(
                ButtonKind::Primary,
                "create-database-snapshot",
                "Take snapshot",
                reason,
                theme,
            )
        };
        let task_action = self.snapshot_page_task_action(
            theme,
            cx,
            key.is_some(),
            needs_recovery,
            busy,
            recovery_profile.filter(|_| profile_current),
        );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_6()
            .bg(rgb(theme.background))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(if profile_current {
                                "Snapshot recovery review"
                            } else {
                                "Database snapshots"
                            })),
                    )
                    .child(task_action),
            )
            .child(
                card(theme)
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .child(section_header(
                        if profile_current {
                            "Recovery review"
                        } else {
                            "Snapshots for this database"
                        },
                        theme,
                    ))
                    .child(if profile_current {
                        div()
                    } else {
                        div()
                            .flex()
                            .gap_2()
                            .child(self.snapshot_page.label.clone())
                            .child(create)
                    })
                    .child(
                        div()
                            .id("database-snapshot-content")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(body),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use super::{
        SnapshotOperation, disabled_reason, label_value, restore_confirmation_body, result_matches_active_connection,
        size_label, visible_entries,
    };
    use bookie_app_services::database_snapshots::{
        DatabaseSnapshotCatalog, DatabaseSnapshotIntent, DatabaseSnapshotRecoveryReport, SnapshotIntentOperation,
        SnapshotRecoveryItem, SnapshotRecoveryPhase, SnapshotRecoveryResolution,
    };
    use bookie_core::{DatabaseSnapshotObjectKind, DatabaseSnapshotRestoreMode};
    use gpui::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use crate::{GridView, text_input};
    use bookie_gpui::source::Synthetic;

    #[gpui::test]
    fn snapshot_load_error_uses_one_error_state(cx: &mut TestAppContext) {
        cx.update(text_input::bind_keys);
        let (view, cx) = cx.add_window_view(|window, cx| {
            GridView::with_source(Arc::new(Synthetic::new(0)), Instant::now(), window, cx)
        });
        view.update(cx, |view, _| {
            view.tabs.open_snapshots();
            view.snapshot_page.error = Some("Snapshot listing failed".into());
        });
        cx.update(|window, cx| window.render_frame(cx));

        assert!(cx.debug_bounds("snapshot-load-error-state").is_some());
        assert!(cx.debug_bounds("snapshot-load-error-banner").is_none());
    }

    #[gpui::test]
    fn interrupted_snapshot_recovery_is_visible(cx: &mut TestAppContext) {
        cx.update(text_input::bind_keys);
        let (view, cx) = cx.add_window_view(|window, cx| {
            GridView::with_source(Arc::new(Synthetic::new(0)), Instant::now(), window, cx)
        });
        view.update(cx, |view, _| {
            view.tabs.open_snapshots();
            view.snapshot_page.recovery = Some(DatabaseSnapshotRecoveryReport {
                items: vec![SnapshotRecoveryItem {
                    intent: DatabaseSnapshotIntent {
                        id: uuid::Uuid::nil(),
                        identity: bookie_core::DatabaseSnapshotIdentity {
                            driver_id: "postgres".into(),
                            server_identity: "test".into(),
                            database_name: "test".into(),
                        },
                        operation: SnapshotIntentOperation::Restore,
                        snapshot_name: "bookie_s_example".into(),
                        label: None,
                        staging_name: Some("bookie_r_example".into()),
                        safety_copy_name: Some("bookie_b_example".into()),
                        phase: SnapshotRecoveryPhase::LiveDatabaseRenamed,
                        metadata: None,
                        safety_metadata: None,
                    },
                    server_objects: Vec::new(),
                    resolution: SnapshotRecoveryResolution::NeedsManualReview,
                }],
            });
        });
        cx.update(|window, cx| window.render_frame(cx));

        assert!(cx.debug_bounds("snapshot-recovery-report").is_some());
    }

    #[gpui::test]
    fn a_disconnected_saved_profile_shows_only_its_recovery_review(cx: &mut TestAppContext) {
        cx.update(text_input::bind_keys);
        let (view, cx) = cx.add_window_view(|window, cx| {
            GridView::with_source(Arc::new(Synthetic::new(0)), Instant::now(), window, cx)
        });
        let id = uuid::Uuid::new_v4();
        view.update(cx, |view, _| {
            view.tabs.open_snapshots();
            view.sidebar.failed_connect = Some((bookie_gpui::live::Origin::Saved(id.to_string()), "missing".into()));
            view.snapshot_page.connection_key = Some(super::saved_recovery_key(id));
            view.snapshot_page.recovery_profile = Some((id, "Production profile".into()));
            view.snapshot_page.recovery = Some(DatabaseSnapshotRecoveryReport { items: Vec::new() });
        });
        cx.update(|window, cx| window.render_frame(cx));

        assert!(cx.debug_bounds("snapshot-recovery-report").is_some());
        assert!(cx.debug_bounds("review-saved-snapshot-recovery-again").is_some());
        assert!(cx.debug_bounds("create-database-snapshot").is_none());
        assert!(cx.debug_bounds("confirm-snapshot-action").is_none());
    }

    #[test]
    fn optional_snapshot_labels_are_trimmed_and_bounded() {
        assert_eq!(label_value(" ").unwrap(), None);
        assert_eq!(
            label_value("  before migration  ").unwrap().as_deref(),
            Some("before migration")
        );
        assert!(label_value(&"x".repeat(257)).is_err());
        assert!(label_value("bad\nlabel").is_err());
    }

    #[test]
    fn snapshot_sizes_use_binary_units() {
        assert_eq!(size_label(1024), "1.0 KiB");
        assert_eq!(size_label(1_048_576), "1.0 MiB");
        assert_eq!(size_label(1_u64 << 40), "1.0 TiB");
    }

    #[test]
    fn native_restore_confirmation_explains_the_destructive_server_behavior() {
        let body = restore_confirmation_body(
            "orders",
            "bookie_s_before",
            DatabaseSnapshotRestoreMode::NativeDestructive,
        );

        assert!(body.contains("permanently loses changes made after this snapshot"));
        assert!(body.contains("cannot make a safety copy"));
        assert!(body.contains("only snapshot"));
        assert!(body.contains("interrupted revert"));
        assert!(body.contains("full backup"));
        assert!(body.contains("reapplies the saved owner"));
        assert!(body.contains("older snapshots leave the current owner unchanged"));
    }

    #[test]
    fn staged_restore_confirmation_keeps_the_safety_copy_promise() {
        assert_eq!(
            restore_confirmation_body(
                "orders",
                "bookie_s_before",
                DatabaseSnapshotRestoreMode::StagedWithSafetyCopy
            ),
            "Replace orders with snapshot bookie_s_before? BookiE will keep the current database as a safety copy."
        );
    }

    #[test]
    fn snapshot_results_are_scoped_to_the_active_connection() {
        assert!(result_matches_active_connection("connection-a", Some("connection-a")));
        assert!(!result_matches_active_connection("connection-a", Some("connection-b")));
        assert!(!result_matches_active_connection("connection-a", None));
    }

    #[test]
    fn snapshot_actions_are_disabled_while_a_job_is_running() {
        let catalog = DatabaseSnapshotCatalog {
            local: Default::default(),
            server_objects: Vec::new(),
            restore_mode: DatabaseSnapshotRestoreMode::StagedWithSafetyCopy,
            preflight: bookie_core::DatabaseSnapshotPreflight {
                identity: bookie_core::DatabaseSnapshotIdentity {
                    driver_id: "postgres".into(),
                    server_identity: "test".into(),
                    database_name: "test".into(),
                },
                can_create: true,
                can_restore: true,
                can_delete: true,
                active_session_count: Some(0),
                size_estimate_bytes: None,
                unavailable_reasons: Vec::new(),
            },
        };
        assert_eq!(
            disabled_reason(&catalog, SnapshotOperation::Delete, true, true).as_deref(),
            Some("A database snapshot operation is already in progress")
        );
    }

    #[test]
    fn create_and_restore_are_disabled_when_the_snapshot_limit_is_full() {
        let catalog = DatabaseSnapshotCatalog {
            local: Default::default(),
            server_objects: (0..5)
                .map(|index| bookie_core::DatabaseSnapshotInfo {
                    name: format!("snapshot-{index}"),
                    kind: if index < 3 {
                        DatabaseSnapshotObjectKind::Snapshot
                    } else {
                        DatabaseSnapshotObjectKind::SafetyCopy
                    },
                    created_at: None,
                    estimated_size_bytes: None,
                })
                .collect(),
            restore_mode: DatabaseSnapshotRestoreMode::StagedWithSafetyCopy,
            preflight: bookie_core::DatabaseSnapshotPreflight {
                identity: bookie_core::DatabaseSnapshotIdentity {
                    driver_id: "postgres".into(),
                    server_identity: "test".into(),
                    database_name: "test".into(),
                },
                can_create: true,
                can_restore: true,
                can_delete: true,
                active_session_count: Some(0),
                size_estimate_bytes: None,
                unavailable_reasons: Vec::new(),
            },
        };

        assert!(disabled_reason(&catalog, SnapshotOperation::Create, true, false).is_some());
        assert!(disabled_reason(&catalog, SnapshotOperation::Restore, true, false).is_some());
        assert_eq!(disabled_reason(&catalog, SnapshotOperation::Delete, true, false), None);
        assert!(disabled_reason(&catalog, SnapshotOperation::Recover, true, false).is_some());

        let native_catalog = DatabaseSnapshotCatalog {
            restore_mode: DatabaseSnapshotRestoreMode::NativeDestructive,
            ..catalog
        };
        assert_eq!(
            disabled_reason(&native_catalog, SnapshotOperation::Restore, true, false),
            None
        );
    }

    #[test]
    fn staging_objects_are_not_shown_as_user_snapshots() {
        let catalog = DatabaseSnapshotCatalog {
            local: Default::default(),
            server_objects: vec![bookie_core::DatabaseSnapshotInfo {
                name: "staging".into(),
                kind: DatabaseSnapshotObjectKind::Staging,
                created_at: None,
                estimated_size_bytes: None,
            }],
            restore_mode: DatabaseSnapshotRestoreMode::StagedWithSafetyCopy,
            preflight: bookie_core::DatabaseSnapshotPreflight {
                identity: bookie_core::DatabaseSnapshotIdentity {
                    driver_id: "postgres".into(),
                    server_identity: "test".into(),
                    database_name: "test".into(),
                },
                can_create: false,
                can_restore: false,
                can_delete: false,
                active_session_count: None,
                size_estimate_bytes: None,
                unavailable_reasons: Vec::new(),
            },
        };
        assert!(visible_entries(&catalog).is_empty());
    }
}
