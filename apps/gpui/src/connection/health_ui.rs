use bookie_app_services::health_report::report_label;
use bookie_core::{HealthReport, hidden_schemas_param};

use crate::*;

pub(crate) const HEALTH_ACTIONS: [(&str, HealthReport); 5] = [
    ("health-vacuum", HealthReport::TableVacuum),
    ("health-bloat", HealthReport::EstimatedBloat),
    ("health-unused-indexes", HealthReport::UnusedIndexes),
    ("health-duplicate-indexes", HealthReport::DuplicateIndexes),
    ("health-seq-scans", HealthReport::SeqScanHeavy),
];

pub(crate) fn health_report_for(id: &str) -> Option<HealthReport> {
    HEALTH_ACTIONS
        .iter()
        .find_map(|(action, report)| (*action == id).then_some(*report))
}

pub(crate) fn health_label(report: HealthReport) -> String {
    format!("Health: {}", report_label(report))
}

impl GridView {
    pub(crate) fn execute_tool_palette_action(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match id {
            "search-values" => self.open_value_search_bar(cx),
            "export-schema-diagram" => self.open_schema_diagram_bar(cx),
            "run-at-cursor" => self.run_at_cursor(cx),
            "paste-cells" => self.paste_cells(cx),
            "paste-literal-cell" => self.paste_literal_cell(cx),
            "filter-rule" => self.open_filter_rule_bar(cx),
            "sort-by" => self.open_sort_dialog(cx),
            "where" => self.focus_where(window, cx),
            "clear-where" => self.clear_where(cx),
            "show-schema-diagram" => self.open_schema_diagram(cx),
            "check-for-updates" => self.check_for_updates_now(cx),
            "about" => self.status = crate::update_ui::about_status(),
            "whats-new" => self.open_whats_new(cx),
            "backup-database" => self.open_backup_bar(false, cx),
            "refresh-table" => self.refresh_table(cx),
            "reconnect" => self.reconnect_now(cx),
            "new-window" => self.open_new_window(cx),
            "disconnect" => self.disconnect(cx),
            "reopen-tab" => self.reopen_closed_tab(window, cx),
            "recent-tab" => self.switch_to_previous_tab(window, cx),
            "toggle-bookmark" => self.toggle_bookmark(cx),
            "next-bookmark" => self.jump_bookmark(true, window, cx),
            "previous-bookmark" => self.jump_bookmark(false, window, cx),
            "clear-bookmarks" => self.clear_bookmarks(cx),
            "export-all-tables" => self.open_tables_export_bar(cx),
            "schema-compare" => self.open_schema_compare(window, cx),
            "compare-table-data" => self.open_data_compare_picker(window, cx),
            "open-sql-file" => self.open_sql_file_bar(false, cx),
            "save-sql-file" => self.open_sql_file_bar(true, cx),
            "restore-database" => self.open_backup_bar(true, cx),
            "manage-database-snapshots" => self.open_database_snapshots(cx),
            _ => match health_report_for(id) {
                Some(report) => self.show_health_report(report, cx),
                None => return false,
            },
        }
        true
    }

    pub(crate) fn health_actions(&self) -> Vec<Action> {
        if !self.health_supported() {
            return Vec::new();
        }
        HEALTH_ACTIONS
            .iter()
            .map(|(id, report)| Action {
                id,
                label: health_label(*report),
                enabled: true,
            })
            .collect()
    }

    pub(crate) fn health_supported(&self) -> bool {
        self.live.as_ref().is_some_and(|session| {
            drivers_registry::default_registry()
                .get(&session.driver_id)
                .is_some_and(|driver| driver.capabilities().supports_table_health_report)
        })
    }

    pub(crate) fn show_health_report(&mut self, report: HealthReport, cx: &mut Context<Self>) {
        let Some(session) = self.live.clone().filter(|_| self.health_supported()) else {
            self.status = "The table and index health reports are available for PostgreSQL connections".into();
            return;
        };
        self.tabs.open_query();
        self.sync_grid_owner(cx);
        if !self.grid_is_query {
            return;
        }
        self.status = format!("Reading {}…", report_label(report).to_lowercase());
        self.begin_background_with_context(
            Work::Tool(crate::ToolKind::Health),
            cx,
            move |cancel| {
                let started = Instant::now();
                let params = [hidden_schemas_param(&[])];
                let result =
                    session.run_query_bound(&report.sql(), &params, bookie_core::HEALTH_ROW_LIMIT as u64, &cancel);
                (started.elapsed(), result)
            },
            move |this, (elapsed, result), cx| match result {
                Ok(table) => {
                    if !this.add_run(Some(std::sync::Arc::new(table)), cx) {
                        return;
                    }
                    if let Some(slot) = this.run_tabs.slots.last_mut() {
                        slot.run.elapsed_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
                    }
                    this.status = bookie_app_services::health_report::report_hint(report);
                }
                Err(message) => this.status = message,
            },
        );
    }
}

#[cfg(test)]
#[path = "health_ui_tests.rs"]
mod tests;
