use crate::palette_state::PaletteMode;
use crate::*;
use bookie_app_services::structure_change_plan::StructureChangeKind;

#[derive(Clone, Copy)]
pub(crate) enum CommandPaletteRow {
    Group(&'static str),
    Command {
        action_index: usize,
        selection_index: usize,
    },
}

pub(crate) fn command_palette_rows(
    shown: &[usize],
    actions: &[bookie_gpui::palette::Action],
    recent_count: usize,
) -> Vec<CommandPaletteRow> {
    let mut rows = Vec::with_capacity(shown.len() + bookie_gpui::palette::GROUPS.len() + 1);
    let mut previous_group = None;
    for (selection_index, action_index) in shown.iter().copied().enumerate() {
        let group = if selection_index < recent_count {
            bookie_gpui::palette::RECENT_GROUP
        } else {
            bookie_gpui::palette::group(actions[action_index].id)
        };
        if previous_group != Some(group) {
            rows.push(CommandPaletteRow::Group(group));
            previous_group = Some(group);
        }
        rows.push(CommandPaletteRow::Command {
            action_index,
            selection_index,
        });
    }
    rows
}

pub(crate) fn command_palette_row_for_selection(rows: &[CommandPaletteRow], selection_index: usize) -> usize {
    rows.iter()
        .position(|row| {
            matches!(row, CommandPaletteRow::Command { selection_index: row_index, .. } if *row_index == selection_index)
        })
        .unwrap_or(0)
}

impl GridView {
    pub(crate) fn palette_actions(&self, cx: &App) -> Vec<Action> {
        if self.palette.fonts {
            return self
                .fonts
                .names
                .iter()
                .map(|name| Action {
                    id: "font-choice",
                    label: name.clone(),
                    enabled: true,
                })
                .collect();
        }
        let check = self.palette.address.as_ref().map(|address| Action {
            id: "check-tcp",
            label: format!("Check TCP port {address}"),
            enabled: true,
        });
        let listen = self.palette.pattern.as_ref().map(|pattern| Action {
            id: "sample-pubsub",
            label: match self.live.as_ref().map(|live| live.driver_id.as_str()) {
                Some("postgres") => format!("Listen to PostgreSQL notifications on {pattern}"),
                _ => format!("Listen to Redis channels {pattern}"),
            },
            enabled: true,
        });
        let follow = self.palette.follow.as_ref().map(|channel| Action {
            id: "follow-pubsub",
            label: match self.live.as_ref().map(|live| live.driver_id.as_str()) {
                Some("redis") => format!("Follow Redis channels {channel} until stopped"),
                _ => format!("Follow PostgreSQL notifications on {channel} until stopped"),
            },
            enabled: self.panel.follow.is_none(),
        });
        let stop = self.panel.follow.as_ref().map(|state| Action {
            id: "stop-follow",
            label: format!("Stop following {}", state.channel),
            enabled: true,
        });
        check
            .into_iter()
            .chain(listen)
            .chain(follow)
            .chain(stop)
            .chain(self.csv_delimiter_actions())
            .chain(self.export_limit_actions())
            .chain(self.grid_actions(cx))
            .chain(self.activity_actions(cx))
            .chain(self.health_actions())
            .chain(self.value_search_actions())
            .chain(self.diagram_actions())
            .chain(self.schema_diagram_actions())
            .chain(self.schema_compare_actions())
            .chain(self.data_compare_actions())
            .chain(self.run_cursor_actions())
            .chain(self.bookmark_actions())
            .chain(self.paste_actions(cx))
            .chain(self.filter_rule_actions(cx))
            .chain(self.server_filter_actions(cx))
            .chain(self.sort_dialog_actions(cx))
            .chain(self.update_actions())
            .chain(self.backup_actions())
            .chain(self.snapshot_actions())
            .chain(self.refresh_actions())
            .chain(self.reconnect_actions())
            .chain(self.new_window_actions())
            .chain(self.disconnect_actions())
            .chain(self.sql_file_actions())
            .chain(self.closed_tab_actions())
            .chain(self.recent_tab_actions())
            .chain(self.tables_export_actions())
            .chain(self.chrome_actions(cx))
            .collect()
    }

    fn export_limit_actions(&self) -> Vec<Action> {
        let typed = self.palette.limit.as_ref().map(|(text, parsed)| Action {
            id: "set-export-limit",
            label: match parsed {
                Ok(_) => format!("Export limit {text}: stop CSV export after {text} rows"),
                Err(()) => format!("Export limit {text}: {}", bookie_gpui::export_limit::error_label()),
            },
            enabled: true,
        });
        let reset = self.export.limit.map(|limit| Action {
            id: "reset-export-limit",
            label: format!(
                "Remove the export limit of {}",
                bookie_gpui::counts::count_noun(limit as u64, "row", "rows")
            ),
            enabled: true,
        });
        typed.into_iter().chain(reset).collect()
    }

    fn csv_delimiter_actions(&self) -> Vec<Action> {
        let typed = self.palette.delimiter.as_ref().map(|(text, parsed)| Action {
            id: "set-csv-delimiter",
            label: match parsed {
                Ok(_) => format!("CSV delimiter {text}: use it for CSV export and copy"),
                Err(error) => format!(
                    "CSV delimiter {text}: {}",
                    bookie_gpui::csv_delimiter::error_label(*error)
                ),
            },
            enabled: true,
        });
        let reset = self.export.csv_delimiter.as_ref().map(|delimiter| Action {
            id: "reset-csv-delimiter",
            label: format!("Reset the CSV delimiter {} to a comma", delimiter.as_str()),
            enabled: true,
        });
        typed.into_iter().chain(reset).collect()
    }

    fn grid_actions(&self, cx: &App) -> Vec<Action> {
        if !self.status_shows_grid(cx) {
            return Vec::new();
        }
        let mut actions = self.grid_nav_actions(cx);
        actions.extend(self.grid_selection_actions(cx));
        actions
    }

    fn grid_nav_actions(&self, cx: &App) -> Vec<Action> {
        let filtering = matches!(self.grid(cx).mode, Mode::Filtered { .. });
        let paged = !self.continuous;
        let action = |id, label: &str, enabled| Action {
            id,
            label: label.to_string(),
            enabled,
        };
        vec![
            action("first", "Go to first page", paged),
            action(
                "previous",
                "Go to previous page",
                paged && self.grid(cx).pager.can_previous(),
            ),
            action("next", "Go to next page", paged && self.grid(cx).pager.can_next()),
            action("last", "Go to last page", paged),
            action(
                "fit-visible-columns",
                "Fit visible columns",
                !self.grid(cx).source.columns().is_empty(),
            ),
            action(
                "reset-grid-widths",
                "Reset column widths",
                !self.grid(cx).source.columns().is_empty(),
            ),
            action("find", "Find in loaded rows", !filtering),
            action("filter", "Filter rows", true),
            action("clear-filter", "Clear filter", filtering),
            action("compare", "Compare results", !self.shows_live_table()),
            action(
                "toggle-column",
                "Show or hide a column…",
                !self.grid(cx).source.columns().is_empty() && self.grid(cx).compare.is_none(),
            ),
            action(
                "show-hidden-columns",
                "Show hidden columns",
                !self.grid(cx).source.columns().is_empty(),
            ),
            action(
                "detail",
                if self.detail_open {
                    "Hide detail panel"
                } else {
                    "Show detail panel"
                },
                true,
            ),
            action(
                "show-row-vertically",
                if self.row_detail_open {
                    "Hide row details"
                } else {
                    "Show row details"
                },
                self.grid(cx).cell_cursor.is_some() && self.grid(cx).compare.is_none(),
            ),
            action(
                "wrap-text",
                if self.wrap_text {
                    "Show cell text on one line"
                } else {
                    "Wrap long cell text"
                },
                true,
            ),
            action(
                "count-table-rows",
                "Count rows in database table",
                self.live.as_ref().is_some_and(|live| {
                    live.supports_table_row_count() && !self.grid_is_query && self.grid(cx).compare.is_none()
                }),
            ),
            action(
                "continuous",
                if self.continuous {
                    "Switch to paged scrolling"
                } else {
                    "Switch to continuous scrolling"
                },
                true,
            ),
        ]
    }

    fn grid_selection_actions(&self, cx: &App) -> Vec<Action> {
        let action = |id, label: &str, enabled| Action {
            id,
            label: label.to_string(),
            enabled,
        };
        vec![
            action(
                "filter-by-value",
                "Filter by the active cell's value",
                self.cell_filter_enabled(cx),
            ),
            action(
                "exclude-value",
                "Exclude the active cell's value",
                self.cell_filter_enabled(cx),
            ),
            action("copy", "Copy selected rows as TSV", self.grid(cx).selection.is_some()),
            action(
                "copy-csv",
                "Copy selected rows as CSV",
                self.grid(cx).selection.is_some(),
            ),
            action(
                "set-cells",
                "Set selected cells to a value…",
                self.set_cells_enabled(cx),
            ),
            action(
                "selection-stats",
                "Show statistics for the selected rows",
                self.selection_stats_enabled(cx),
            ),
            action("export-file", "Export to a file…", self.export_file_enabled(cx)),
            action("export-csv", "Copy current page or selection as CSV", true),
            action(
                "copy-json",
                "Copy selected rows as JSON",
                self.grid(cx).selection.is_some(),
            ),
            action(
                "copy-markdown",
                "Copy selected rows as a Markdown table",
                self.grid(cx).selection.is_some(),
            ),
            action(
                "copy-in-list",
                "Copy the active column as an IN list",
                self.grid(cx).selection.is_some(),
            ),
            action(
                "copy-insert",
                "Copy selected rows as INSERT statements",
                self.grid(cx).selection.is_some() && !self.grid_is_query && !self.catalog.tables.is_empty(),
            ),
            action(
                "copy-json-lines",
                "Copy selected rows as JSON Lines",
                self.grid(cx).selection.is_some(),
            ),
            action(
                "copy-values",
                "Copy selected rows as a VALUES list",
                self.grid(cx).selection.is_some(),
            ),
            action(
                "copy-update",
                "Copy selected rows as UPDATE statements",
                self.grid(cx).selection.is_some() && !self.grid_is_query && !self.catalog.tables.is_empty(),
            ),
            action(
                "copy-delete",
                "Copy selected rows as DELETE statements",
                self.grid(cx).selection.is_some() && !self.grid_is_query && !self.catalog.tables.is_empty(),
            ),
            action(
                "copy-select",
                "Copy selected rows as SELECT statements",
                self.grid(cx).selection.is_some() && !self.grid_is_query && !self.catalog.tables.is_empty(),
            ),
            action(
                "copy-upsert",
                "Copy selected rows as upsert statements",
                self.grid(cx).selection.is_some()
                    && !self.grid_is_query
                    && self
                        .live
                        .as_ref()
                        .is_some_and(|live| bookie_core::sql_literal::supports_keyed_upsert(&live.driver_id)),
            ),
            action(
                "copy-where",
                "Copy selected rows as a WHERE clause",
                self.grid(cx).selection.is_some() && !self.grid_is_query && !self.catalog.tables.is_empty(),
            ),
            action(
                "copy-text-table",
                "Copy selected rows as a text table",
                self.grid(cx).selection.is_some(),
            ),
            action(
                "clear-selection",
                "Clear row selection",
                self.grid(cx).selection.is_some(),
            ),
            action("edit", "Edit the active cell", self.grid(cx).cell_cursor.is_some()),
            action(
                "discard-view-edits",
                "Discard all view-only edits",
                self.has_view_edits(cx),
            ),
        ]
    }

    fn activity_actions(&self, cx: &App) -> Vec<Action> {
        let action = |id, label: &str, enabled| Action {
            id,
            label: label.to_string(),
            enabled,
        };
        let supported = self
            .live
            .as_ref()
            .map(|live| bookie_core::activity_kinds(&live.driver_id))
            .unwrap_or_default();
        let has = |kind| supported.contains(&kind);
        vec![
            action(
                "sessions",
                if self.live.as_ref().is_some_and(|l| l.driver_id == "postgres") {
                    "Show PostgreSQL sessions and blockers"
                } else {
                    "Show active database sessions"
                },
                has(bookie_core::ActivityQuery::Sessions),
            ),
            action(
                "blocking-locks",
                "Show blocking locks",
                has(bookie_core::ActivityQuery::BlockingLocks),
            ),
            action(
                "long-running",
                "Show long-running queries",
                has(bookie_core::ActivityQuery::LongRunning),
            ),
            action(
                "replication-lag",
                "Show replication status and lag",
                has(bookie_core::ActivityQuery::ReplicationLag),
            ),
            action(
                "server-variables",
                "Show server variables and configuration",
                has(bookie_core::ActivityQuery::ServerVariables),
            ),
            action(
                "server-status",
                "Show server runtime status",
                has(bookie_core::ActivityQuery::ServerStatus),
            ),
            action(
                "cancel-process",
                "Cancel selected server process",
                self.live
                    .as_ref()
                    .is_some_and(|l| l.driver_id == "postgres" || l.driver_id == "mysql")
                    && self.grid_is_query
                    && self
                        .runs(cx)
                        .slots
                        .get(self.runs(cx).active)
                        .is_some_and(|slot| slot.cancel_process),
            ),
            action("status", "Show connection and tunnel status", self.live.is_some()),
        ]
    }

    fn chrome_actions(&self, cx: &App) -> Vec<Action> {
        let mut actions = self.picker_actions(cx);
        actions.extend(self.structure_actions(cx));
        actions.extend(self.workspace_actions(cx));
        actions.extend(self.filter_actions());
        actions.extend(self.style_actions(cx));
        actions
    }

    fn picker_actions(&self, cx: &App) -> Vec<Action> {
        let action = |id, label: &str, enabled| Action {
            id,
            label: label.to_string(),
            enabled,
        };
        vec![
            action("quick-switcher", "Go to table…", !self.catalog.tables.is_empty()),
            action("jump-column", "Jump to column…", self.shows_grid()),
            action("keyboard-shortcuts", "Edit keyboard shortcuts", true),
            action("shortcuts", "Keyboard shortcuts…", true),
            action(
                "go-to-last-edit",
                "Go to last edit",
                self.query_tab.read(cx).last_edit.is_some(),
            ),
            action(
                "save-favorite",
                "Save as favorite",
                matches!(self.tabs.current(), Tab::Query),
            ),
            action("favorites", "Open favorite…", true),
            action(
                "recover-workspace-drafts",
                "Import saved workspace queries",
                self.saved_connection_id().is_some(),
            ),
            action("undo-edit", "Undo edit", self.can_undo_edit(cx)),
            action("redo-edit", "Redo edit", self.can_redo_edit(cx)),
            action(
                "save-changes",
                "Save changes…",
                self.can_save_edits(cx) && !self.cell_edit(cx).edits.is_empty(),
            ),
            action(
                "import-csv",
                "Import file…",
                self.row_change_enabled(cx)
                    && self.driver_imports_rows()
                    && (self.import_data_model() != Some(bookie_core::DataModel::Relational)
                        || self
                            .grid(cx)
                            .source
                            .operation_not_denied(bookie_gpui::source::WriteOperation::Insert)),
            ),
            action(
                "resolve-outcome",
                "Resolve unknown write outcome…",
                self.resolve_enabled(),
            ),
            action("insert-row", "Add row…", self.insert_operation_enabled(cx)),
            action(
                "replace-in-rows",
                "Replace text in loaded rows…",
                self.replace_enabled(cx),
            ),
            action(
                "duplicate-row",
                "Duplicate the active row…",
                self.duplicate_active_row_enabled(cx),
            ),
            action(
                "auto-refresh",
                if self.auto_refresh(cx) {
                    "Stop refreshing the table automatically"
                } else {
                    "Refresh the table every 15 seconds"
                },
                self.shows_live_table(),
            ),
            action(
                "delete-rows",
                "Delete rows…",
                self.delete_operation_enabled(cx)
                    && (self.grid(cx).selection.is_some() || self.grid(cx).cell_cursor.is_some())
                    && self.cell_edit(cx).edits.is_empty()
                    && self.grid(cx).compare.is_none(),
            ),
            action("delete-favorite", "Delete a favorite…", true),
            action(
                "reveal-sidebar",
                "Reveal table in sidebar",
                matches!(self.tabs.current(), Tab::Table(_)),
            ),
            action("collapse-sidebar-sections", "Collapse the sidebar tree", true),
            action("sidebar-active-only", "Show only the active table in the sidebar", true),
            action("notifications", "Show notifications", true),
            action("sidebar-regex", "Filter the sidebar with a regular expression", true),
            action(
                "append-pages",
                if self.grid(cx).pager.append {
                    "Replace the page when paging"
                } else {
                    "Append the next page when paging"
                },
                self.status_shows_grid(cx),
            ),
        ]
    }

    fn filter_actions(&self) -> Vec<Action> {
        let enabled = self.saved_filter_enabled();
        let action = |id, label: &str| Action {
            id,
            label: label.to_string(),
            enabled,
        };
        vec![
            action("save-filter", "Save the current filter…"),
            action("saved-filters", "Apply a saved filter…"),
            action("delete-saved-filter", "Delete a saved filter…"),
        ]
    }

    fn structure_actions(&self, cx: &App) -> Vec<Action> {
        let action = |id, label: &str, enabled| Action {
            id,
            label: label.to_string(),
            enabled,
        };
        vec![
            action(
                "show-create-table",
                "Show CREATE statement",
                self.structure_info_enabled(cx),
            ),
            action("empty-table", "Empty table…", self.row_change_enabled(cx)),
            action("drop-table", "Drop table…", self.row_change_enabled(cx)),
            action("go-to-reference", "Go to the referenced row", self.fk_nav_enabled(cx)),
            action("peek-foreign-key", "Peek referenced row", self.fk_nav_enabled(cx)),
            action(
                "pick-foreign-key",
                "Choose a referenced value…",
                self.fk_nav_enabled(cx)
                    && self.grid(cx).source.editable()
                    && self
                        .grid(cx)
                        .cell_cursor
                        .is_some_and(|cursor| self.grid(cx).source.update_column_not_denied(cursor.column)),
            ),
            action("show-referencing", "Show referencing rows", self.fk_nav_enabled(cx)),
            action("show-structure", "Structure", self.structure_info_enabled(cx)),
            action("add-column", "Add a column…", self.row_change_enabled(cx)),
            action("rename-column", "Rename a column…", self.row_change_enabled(cx)),
            action("alter-column", "Change a column…", self.row_change_enabled(cx)),
            action(
                "edit-column-comment",
                "Edit a column comment…",
                self.row_change_enabled(cx)
                    && self.live.as_ref().is_some_and(|live| {
                        bookie_app_services::structure_change_plan::supports_edit_column_comment(&live.driver_id)
                    }),
            ),
            action("drop-column", "Drop a column…", self.row_change_enabled(cx)),
            action("add-index", "Create an index…", self.row_change_enabled(cx)),
            action("drop-index", "Drop an index…", self.row_change_enabled(cx)),
            action("rename-table", "Rename the table…", self.row_change_enabled(cx)),
            action(
                "edit-table-comment",
                "Edit the table comment…",
                self.row_change_enabled(cx)
                    && self
                        .live
                        .as_ref()
                        .is_some_and(|live| bookie_core::sql_ddl::supports_table_comment(&live.driver_id)),
            ),
            action(
                "add-foreign-key",
                "Add a foreign key…",
                self.foreign_key_change_enabled(cx),
            ),
            action(
                "drop-foreign-key",
                "Drop a foreign key…",
                self.foreign_key_change_enabled(cx),
            ),
        ]
    }

    fn workspace_actions(&self, cx: &App) -> Vec<Action> {
        let action = |id, label: &str, enabled| Action {
            id,
            label: label.to_string(),
            enabled,
        };
        let schema_context = self.schema_context.as_ref().map_or_else(
            || "Choose schema or database…".to_owned(),
            |schema| format!("Schema context: {}…", self.database_for_display(schema)),
        );
        let mut actions = vec![
            action("query", "New query", true),
            action("run", "Run all", matches!(self.tabs.current(), Tab::Query)),
            action("stop-query", "Stop query", self.can_stop_query()),
            action(
                "explain",
                "Explain",
                matches!(self.tabs.current(), Tab::Query) && self.live.is_some(),
            ),
            action("data-dictionary", "Show the data dictionary", self.live.is_some()),
            action(
                "previous-run",
                "Previous result",
                matches!(self.tabs.current(), Tab::Query)
                    && !self.runs(cx).slots.is_empty()
                    && self.runs(cx).active > 0,
            ),
            action(
                "next-run",
                "Next result",
                matches!(self.tabs.current(), Tab::Query) && self.runs(cx).active + 1 < self.runs(cx).slots.len(),
            ),
            action(
                "pin-run",
                "Keep or release this result",
                matches!(self.tabs.current(), Tab::Query) && !self.runs(cx).slots.is_empty(),
            ),
            action(
                "close-run",
                "Close current result",
                matches!(self.tabs.current(), Tab::Query) && !self.runs(cx).slots.is_empty(),
            ),
            action(
                "results",
                if self.panel.open {
                    "Hide the results pane"
                } else {
                    "Show the results pane"
                },
                matches!(self.tabs.current(), Tab::Query),
            ),
            action("home", "Open home", true),
            action("new-connection", "New connection…", true),
            action("import-connections", "Import connections…", true),
            action("export-connections", "Export connections…", true),
            action(
                "save-snippet",
                "Save the editor text as a snippet…",
                matches!(self.tabs.current(), Tab::Query),
            ),
            action("delete-snippet", "Delete a saved snippet…", true),
            action(
                "cancel-process-by-id",
                "Cancel a server query by process id…",
                self.live.as_ref().is_some_and(|live| {
                    bookie_app_services::server_process::cancel_statement(&live.driver_id, 1).is_some()
                }),
            ),
            action(
                "show-hidden-schemas",
                "Show hidden schemas",
                !self.sidebar.hidden_schemas.is_empty(),
            ),
            action("import-snippets", "Import snippets…", true),
            action("export-snippets", "Export snippets…", true),
            action(
                "insert-snippet",
                "Insert a saved snippet…",
                matches!(self.tabs.current(), Tab::Query),
            ),
            action("history", "Open history", true),
            action("audit", "Open audit log", true),
            action("settings", "Open settings", true),
            action(
                "table",
                &format!("Open {}", self.table_name_for_display(&self.quick_open_table())),
                !self.catalog.tables.is_empty(),
            ),
        ];
        if self.supports_schema_context() {
            actions.push(action("schema-context", &schema_context, true));
        }
        actions
    }

    fn style_actions(&self, cx: &App) -> Vec<Action> {
        let action = |id, label: &str, enabled| Action {
            id,
            label: label.to_string(),
            enabled,
        };
        vec![
            action(
                "sidebar",
                if self.sidebar_visible(cx) {
                    "Hide sidebar"
                } else {
                    "Show sidebar"
                },
                true,
            ),
            action("font", "Choose font…", true),
            action("select-theme", "Choose color theme…", true),
            action(
                "toggle-privacy",
                bookie_gpui::keymap::Command::TogglePrivacy.title(),
                true,
            ),
            action(
                "theme",
                if self.dark_mode {
                    "Switch to light theme"
                } else {
                    "Switch to dark theme"
                },
                true,
            ),
        ]
    }

    pub(crate) fn palette_shown(&self, cx: &App) -> Vec<usize> {
        palette_matches(
            self.palette.input.read(cx).content(),
            &self.palette_actions(cx),
            &self.palette.recent,
        )
    }

    pub(crate) fn palette_command_display(&self, cx: &App) -> (Vec<Action>, Vec<CommandPaletteRow>, usize) {
        let actions = self.palette_actions(cx);
        let query = self.palette.input.read(cx).content();
        let shown = palette_matches(query, &actions, &self.palette.recent);
        let recent_count = bookie_gpui::palette::recent_shown(query, &actions, &self.palette.recent).len();
        let count = shown.len();
        let rows = command_palette_rows(&shown, &actions, recent_count);
        (actions, rows, count)
    }

    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette.open = true;
        self.palette.fonts = false;
        self.palette.mode = PaletteMode::Commands;
        self.palette.input.update(cx, |input, cx| {
            input.set_placeholder(PaletteMode::Commands.placeholder(), cx)
        });
        self.palette.index = 0;
        self.palette.input.update(cx, |input, cx| input.set_content("", cx));
        window.focus(&self.palette.input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette.open = false;
        self.palette.fonts = false;
        self.palette.mode = PaletteMode::Commands;
        self.focus_grid(window, cx);
        cx.notify();
    }

    pub(crate) fn run_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.mode != PaletteMode::Commands {
            return self.run_picker(window, cx);
        }
        let actions = self.palette_actions(cx);
        let shown = palette_matches(self.palette.input.read(cx).content(), &actions, &self.palette.recent);
        let Some(index) = shown
            .get(self.palette.index.min(shown.len().saturating_sub(1)))
            .copied()
        else {
            return;
        };
        let id = actions[index].id;
        if id == "font-choice" {
            self.fonts.current = actions[index].label.clone().into();
            self.close_palette(window, cx);
            return;
        }
        bookie_gpui::palette::remember_recent(&mut self.palette.recent, id);
        self.close_palette(window, cx);
        self.execute_palette_action(id, window, cx);
        cx.notify();
    }

    pub(crate) fn run_palette_id(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.execute_palette_action(id, window, cx);
    }

    pub(crate) fn execute_palette_action(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.execute_grid_palette_action(id, window, cx)
            || self.execute_activity_palette_action(id, window, cx)
            || self.execute_workspace_palette_action(id, window, cx)
    }

    pub(crate) fn open_query_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.review_before_leaving_table_row(None, window, cx) {
            return;
        }
        self.tabs.open_query();
        self.sync_grid_owner(cx);
        if self.live.is_some() {
            self.focus_editor = true;
        } else {
            self.focus_grid(window, cx);
        }
    }

    fn open_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette(window, cx);
        self.palette.fonts = true;
    }

    fn execute_grid_palette_action(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if matches!(id, "first" | "previous" | "next" | "last" | "continuous")
            && self.review_before_leaving_table_row(None, window, cx)
        {
            return true;
        }
        match id {
            "pick-foreign-key" => self.begin_fk_pick(window, cx),
            "first" => self.update_grid(cx, |grid| grid.pager.first()),
            "previous" => self.update_grid(cx, |grid| grid.pager.previous()),
            "next" => self.update_grid(cx, |grid| grid.pager.next()),
            "last" => self.update_grid(cx, |grid| grid.pager.last()),
            "fit-visible-columns" => self.fit_visible_grid_columns(window, cx),
            "reset-grid-widths" => self.reset_grid_widths(window, cx),
            "find" => window.focus(&self.filters(cx).find.read(cx).focus_handle(cx), cx),
            "filter" => self.show_filter_input(window, cx),
            "clear-filter" => self.clear_filter(cx),
            "compare" => self.compare(false, cx),
            "detail" => self.toggle_detail(),
            "wrap-text" => self.wrap_text = !self.wrap_text,
            "go-to-last-edit" => self.go_to_last_edit(window, cx),
            "keyboard-shortcuts" => self.open_settings_page(crate::keyboard_settings_ui::SettingsPage::Keyboard, cx),
            "show-row-vertically" => self.toggle_row_detail(),
            "count-table-rows" => self.count_table_rows(cx),
            "continuous" => {
                self.continuous = !self.continuous;
            }
            "copy" => self.copy_selection(false, cx),
            "filter-by-value" => self.filter_by_active_cell(false, cx),
            "exclude-value" => self.filter_by_active_cell(true, cx),
            "copy-csv" => self.copy_selection_as(CopyFormat::Csv, cx),
            "export-csv" => self.export_selection_or_page(cx),
            "export-file" => self.open_export_file_bar(cx),
            "set-cells" => self.open_set_cells_bar(cx),
            "selection-stats" => self.show_selection_stats(cx),
            "set-csv-delimiter" => self.set_csv_delimiter(),
            "reset-csv-delimiter" => self.set_csv_delimiter_to(None),
            "set-export-limit" => self.set_export_limit(),
            "reset-export-limit" => self.set_export_limit_to(None),
            "copy-json" => self.copy_selection_as(CopyFormat::Json, cx),
            "copy-markdown" => self.copy_selection_as(CopyFormat::Markdown, cx),
            "copy-in-list" => self.copy_selection_as(CopyFormat::InList, cx),
            "copy-insert" => self.copy_selection_as(CopyFormat::Insert, cx),
            "copy-json-lines" => self.copy_selection_as(CopyFormat::JsonLines, cx),
            "copy-values" => self.copy_selection_as(CopyFormat::Values, cx),
            "copy-update" => self.copy_selection_as(CopyFormat::Update, cx),
            "copy-delete" => self.copy_selection_as(CopyFormat::Delete, cx),
            "copy-select" => self.copy_selection_as(CopyFormat::Select, cx),
            "copy-upsert" => self.copy_selection_as(CopyFormat::Upsert, cx),
            "copy-where" => self.copy_selection_as(CopyFormat::WhereClause, cx),
            "copy-text-table" => self.copy_selection_as(CopyFormat::TextTable, cx),
            "discard-view-edits" => self.discard_view_edits(cx),
            "clear-selection" => self.update_grid(cx, |grid| grid.selection = None),
            "edit" => self.grid_key("enter", false, false, window, cx),
            _ => return false,
        }
        true
    }

    fn execute_activity_palette_action(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match id {
            "sessions" => self.show_sessions(window, cx),
            "cancel-process" => {
                self.cancel_selected_process(cx);
            }
            "blocking-locks" => self.show_activity(bookie_core::ActivityQuery::BlockingLocks, window, cx),
            "long-running" => self.show_activity(bookie_core::ActivityQuery::LongRunning, window, cx),
            "replication-lag" => self.show_activity(bookie_core::ActivityQuery::ReplicationLag, window, cx),
            "server-variables" => self.show_activity(bookie_core::ActivityQuery::ServerVariables, window, cx),
            "server-status" => self.show_activity(bookie_core::ActivityQuery::ServerStatus, window, cx),
            "kafka-topics" => {
                if let Some(broker) = self.palette.address.clone() {
                    self.kafka_topics(broker, cx);
                }
            }
            "status" => self.show_status(cx),
            "follow-pubsub" => {
                if let Some(channel) = self.palette.follow.clone() {
                    self.start_follow(channel, cx);
                }
            }
            "stop-follow" => self.stop_follow(cx),
            "sample-pubsub" => {
                if let Some(pattern) = self.palette.pattern.clone() {
                    self.sample_pubsub(pattern, cx);
                }
            }
            "check-tcp" => {
                if let Some(address) = self.palette.address.clone() {
                    self.check_tcp(address, cx);
                }
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn execute_edit_palette_action(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            "save-changes" => self.request_save(cx),
            "undo-edit" => self.undo_edit(cx),
            "redo-edit" => self.redo_edit(cx),
            "delete-rows" => self.request_delete(cx),
            "import-csv" => self.open_import_bar(cx),
            "show-structure" => self.show_structure(cx),
            "go-to-reference" => self.go_to_referenced_row(cx),
            "peek-foreign-key" => self.peek_referenced_row(cx),
            "show-referencing" => self.show_referencing_rows(cx),
            "show-create-table" => self.show_create_table(cx),
            "empty-table" => self.open_structure_bar(StructureChangeKind::TruncateTable, cx),
            "drop-table" => self.open_structure_bar(StructureChangeKind::DropTable, cx),
            "resolve-outcome" => self.open_resolve_panel(cx),
            "add-column" => self.open_structure_bar(StructureChangeKind::AddColumn, cx),
            "rename-column" => self.open_structure_bar(StructureChangeKind::RenameColumn, cx),
            "alter-column" => self.open_structure_bar(StructureChangeKind::AlterColumn, cx),
            "edit-column-comment" => self.open_structure_bar(StructureChangeKind::EditColumnComment, cx),
            "edit-table-comment" => self.open_structure_bar(StructureChangeKind::EditTableComment, cx),
            "drop-column" => self.open_structure_bar(StructureChangeKind::DropColumn, cx),
            "add-index" => self.open_structure_bar(StructureChangeKind::AddIndex, cx),
            "drop-index" => self.open_structure_bar(StructureChangeKind::DropIndex, cx),
            "rename-table" => self.open_structure_bar(StructureChangeKind::RenameTable, cx),
            "add-foreign-key" => self.open_structure_bar(StructureChangeKind::AddForeignKey, cx),
            "drop-foreign-key" => self.open_structure_bar(StructureChangeKind::DropForeignKey, cx),
            "insert-row" => self.open_insert_form(cx),
            "duplicate-row" => self.duplicate_active_row(cx),
            "replace-in-rows" => self.open_replace_bar(cx),
            "auto-refresh" => self.toggle_auto_refresh(cx),
            _ => return false,
        }
        true
    }

    fn execute_workspace_palette_action(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match id {
            "font" => self.open_font_picker(window, cx),
            "sidebar" => self.toggle_sidebar(cx),
            "quick-switcher" => self.open_picker(PaletteMode::Tables, window, cx),
            "jump-column" => self.open_picker(PaletteMode::Columns, window, cx),
            "shortcuts" => self.open_picker(PaletteMode::Shortcuts, window, cx),
            "save-favorite" => self.save_favorite(cx),
            "favorites" => self.open_picker(PaletteMode::Favorites, window, cx),
            "recover-workspace-drafts" => self.recover_workspace_drafts(cx),
            "save-filter" => self.open_picker(PaletteMode::NameFilter, window, cx),
            "select-theme" => self.open_picker(PaletteMode::Themes, window, cx),
            "schema-context" => self.open_picker(PaletteMode::SchemaContext, window, cx),
            "saved-filters" => self.open_picker(PaletteMode::SavedFilters, window, cx),
            "delete-saved-filter" => self.open_picker(PaletteMode::DeleteSavedFilter, window, cx),
            _ if self.execute_edit_palette_action(id, cx) => {}
            "delete-favorite" => self.open_picker(PaletteMode::DeleteFavorite, window, cx),
            "reveal-sidebar" => self.reveal_in_sidebar(cx),
            "collapse-sidebar-sections" => self.collapse_sidebar_sections(),
            "sidebar-active-only" => self.toggle_sidebar_active_only(),
            "notifications" => self.toggle_notifications(window, cx),
            "sidebar-regex" => self.toggle_sidebar_regex(cx),
            "append-pages" => self.toggle_append_pages(cx),
            "import-connections" => self.pick_connection_import(cx),
            "export-connections" => self.pick_connection_export(cx),
            "save-snippet" => self.open_picker(PaletteMode::NameSnippet, window, cx),
            "delete-snippet" => self.open_picker(PaletteMode::DeleteSnippet, window, cx),
            "cancel-process-by-id" => self.open_picker(PaletteMode::ProcessId, window, cx),
            "show-hidden-schemas" => self.show_hidden_schemas(cx),
            "import-snippets" => self.pick_snippet_import(cx),
            "export-snippets" => self.pick_snippet_export(cx),
            "insert-snippet" => self.open_picker(PaletteMode::Snippets, window, cx),
            "new-connection" => {
                self.reset_connection_form(cx);
                self.open_connection_dialog(cx);
                self.sync_grid_owner(cx);
            }
            "toggle-column" => self.open_picker(PaletteMode::ToggleColumn, window, cx),
            "show-hidden-columns" => self.show_all_hidden_columns(window, cx),
            "audit" => {
                self.tabs.open_audit_log();
                self.reload_audit_page(cx);
                self.sync_grid_owner(cx);
            }
            "history" => {
                self.tabs.open_history();
                self.reload_history_page(cx);
                self.sync_grid_owner(cx);
            }
            "settings" => {
                self.tabs.open_settings();
                self.sync_grid_owner(cx);
            }
            "home" => self.select_tab(0, window, cx),
            "query" => self.open_query_tab(window, cx),
            "run" => self.run_query(cx),
            "stop-query" => self.stop_query(),
            "explain" => self.explain_query(cx),
            "data-dictionary" => self.show_data_dictionary(cx),
            _ if self.execute_tool_palette_action(id, window, cx) => {}
            "previous-run" => self.activate_run(self.runs(cx).active - 1, cx),
            "next-run" => self.activate_run(self.runs(cx).active + 1, cx),
            "pin-run" => self.toggle_run_pin(cx),
            "close-run" => self.close_run(self.runs(cx).active, cx),
            "results" => self.run_command(bookie_gpui::keymap::Command::ToggleResults, window, cx),
            "table" => {
                let name = self.quick_open_table();
                self.open_table_named(&name, window, cx);
            }
            "toggle-privacy" => self.toggle_privacy(cx),
            "theme" => {
                self.dark_mode = !self.dark_mode;
                Theme::current(cx).toggled().install(cx);
                window.refresh();
            }
            _ => return false,
        }
        true
    }
}
