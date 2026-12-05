# Database workspace

Draft behavior extracted from the GPUI app in `apps/gpui`. [AGENTS](../../AGENTS.md) and accepted ADRs remain authoritative. Gaps versus the linux-v0.2.12 tree belong in [archive/design/gpui-feature-gaps.md](../../docs/archive/design/gpui-feature-gaps.md), not here ([ADR 0060](../../docs/decisions/0060-erase-gtk-from-live-docs.md)).

## Purpose

Describe the GPUI window: SQL editor, result tabs, sidebar catalog, grid, export and the live session path through `bookie-app-services` and `PolicyGuard`.

## Scope

- Query and table tabs in one GPUI window (`apps/gpui`).
- Run selected text, statement at caret, and run-all.
- Sidebar catalog tree, structure and schema diagram entry points.
- Grid paging, filter, find, compare, staged edits and guarded Save.
- File and clipboard export of loaded rows.
- Synthetic default source and live connection bootstrap.

## Out of scope

- What SQL may run after connect ([governed-sql](../governed-sql/spec.md)).
- SSH host-key trust ([ssh-transport](../ssh-transport/spec.md)).
- Credential storage ([secret-storage](../secret-storage/spec.md)).
- Legacy GTK chrome, removed from the tree ([GTK archive](../../docs/archive/gtk/README.md)).

## Editor

**Ctrl+Enter** (`RunAtCursor`) runs a non-blank selection when one exists; otherwise the statement that contains the caret (`run_target` in `apps/gpui/src/editor/run_cursor_ui.rs`). An empty selection or a caret outside a complete statement reports a status message and does not dispatch SQL. **Ctrl+Shift+Enter** (`RunQuery` / Run all) executes the whole buffer one statement at a time, at most 64 statements; the run stops at the first failure and the status names the failed statement. Several statements with parameters are refused; run them one at a time. Overlapping runs are refused while a query is already running. Escape in the SQL editor or **Stop query** cancels the in-flight run; a stopped run is kept as a cancelled result tab, not shown as an error.

Live query tabs are read-only outside the explicit transaction flow (Begin, run, then Commit or Rollback) ([ADR 0057](../../docs/decisions/0057-interactive-transactions-are-tab-owned-sessions.md)). The same statement planner, parameter binding, policy and audit pipeline handles editor execution ([ADR 0016](../../docs/decisions/0016-governed-consumer-seam.md)).

**Ctrl+T** opens or focuses the single Query tab (SQL editor above a draggable split, result pane below). **Ctrl+J** toggles the results panel. Each successful or failed statement of a run that produces a result gets its own result sub-tab within the shared retention budget (at most 64 result tabs and 256 MiB estimated retained bytes across them). Result views include Table data, Summary, Messages and optional Plan/Chart; there is no separate Errors view—failures and server messages land in Messages (with Go to error when a position still maps). The gutter marks the current run target. Matching parentheses, selected-word occurrences and server error positions (when the submitted SQL still matches the buffer) are highlighted. **Ctrl+Space** requests SQL and catalog suggestions.

## Navigation

**Ctrl+B** toggles the sidebar. The docked sidebar is resizable (default 340 px in `apps/gpui/src/sidebar/sidebar_state.rs`) and auto-collapses once when the window is narrower than 760 px. It shows a search box and a connection → database → table tree; typing filters tables and expands matching branches. Clicking a table can expand an inline field list. Structure opens as an overlay summary or CREATE script, not a separate Structure workspace tab. Right-click a table for Open data, Structure, Show CREATE, SELECT in the query editor, Copy name, Export table, and (on writable connections) Empty table / Drop table after an exact-name confirmation and the guarded review. Connection-bundle import and export live in the toolbar **Import / Export** menu, not the sidebar.

The permanent Home tab shows Quick Start, shortcuts and query history. With four or more saved connections, Quick Start adds a search field that matches connection name, driver and visible location; privacy mode omits location from matching. Saved connection rows may show a color dot and relative last-used time; connections with a Dev, Staging or Prod environment show an environment chip. Table tabs are closable. For a saved connection and database, `WorkspaceStore` restores the remembered table/query tab layout, active tab and hidden schemas. Restored table tabs reload from the live session, so their prior filter, sort, page and cursor state is not restored; a remembered Query tab does not contain its editor buffer. The separate last-closed query draft can be reopened after restart, with its SQL and line bookmarks (Ctrl+F2 toggles one, Ctrl+Shift+Up and Ctrl+Shift+Down jump, the palette clears them; they follow lines when text above changes and are dropped with deleted lines; at most 256 per query, stored as line numbers only beside the draft). This is a partial tab-layout restore, not a full editor/result-tab restore.

Schema diagrams open from Commands on a live connection: layout save, Mermaid/DBML export, and guarded Create table / Add columns / Add relationship on eligible writable connections.

## Grid and results

The grid uses the `DataTable` component from `gpui-kit` (`apps/gpui/src/grid/grid_table.rs`). A cell cursor is always present while rows are shown. Arrow keys, Page Up/Down, Home/End and Ctrl+Home/End move the cursor; Space selects the row; Enter or F2 edits. Visible cell text is capped at 512 Unicode characters; editing and copy use full values up to the editor limits.

Table tabs send a WHERE clause and sort through the shared browse query (server-side). A separate filter row (Ctrl+F) applies only to loaded rows. Named filters are scoped to a saved connection, schema and table; the command palette saves, applies and deletes them. Save and delete operations report success or failure in the status/notice area. Find (10,000-match cap), Show matching rows and compare run on the background executor; stale replies are dropped by generation. Copy is limited to 5,000 rows as tab-separated text through `bookie-app-services::result_copy`.

Live table loads and buffered query results are capped at 100,000 rows within decoded byte and cell budgets. Eligible single PostgreSQL reads stream through a guarded read-only snapshot into encrypted temporary storage. The grid shows received rows while the query runs. Scrolling and pagination load saved pages as needed. Find, filter, and full export use the saved pages after successful completion. The status distinguishes a complete result from a receiving, cancelled, timed-out, failed, or incomplete/truncated result. Full-result export is unavailable for an incomplete result. The application does not re-execute the query to navigate or export the saved result.

PostgreSQL table browsing uses a read-only repeatable-read cursor for each load. Other drivers use separate page reads. Browse row counts use exact counts with the active filter when present.

By default the window shows a synthetic `ResultSource` (`Synthetic` in `apps/gpui/src/source.rs`) with no database. `BOOKIE_PROTOTYPE_CONNECTION` / `BOOKIE_PROTOTYPE_FILE` / `BOOKIE_PROTOTYPE_TABLE` select a live or file-backed table through app-services. Production builds still print `PROTOTYPE_FIRST_FRAME` on first paint.

Staged edits on an eligible live table show an amber underline and reach the database only through the guarded review and Save flow. Query tabs refuse writes outside the transaction flow. Boolean and enum/set cells use dedicated pickers where the column metadata supplies values. Foreign-key candidate pickers and session temporary tables in the sidebar are not yet exposed in GPUI (see known limitations).

## Export

Clipboard export copies the current page or selection as CSV (or other copy formats from the palette). File export opens a dialog with CSV (comma, semicolon, tab or pipe), JSON, JSON Lines, Markdown, HTML, XML, SQL INSERT (table results on engines that support SQL literals) and Excel (when rows fit one worksheet). Row scopes are Selected rows, Current page, Filtered / loaded rows and Full result; Full result is offered only when the result is complete and, for a table, the load used one snapshot. Export never fetches rows that are not already loaded, except the separate Export Tables as CSV path that uses shared snapshot export where the driver supports it ([ADR 0014](../../docs/decisions/0014-full-table-export-snapshot.md)).

Palette commands `csv delimiter <text>` (1–8 characters, no quote or line break) and `export limit <n>` (whole number ≥ 1) apply until the app closes; they never enable an unsupported snapshot scope.

CSV/XLSX import for eligible saved writable connections uses the guarded review flow; the import preview is capped at 1,000 rows per run. Relational imports run in one transaction. Redis and MongoDB imports are not atomic across rows, so earlier writes may remain if a later row fails.

## Settings and persistence

Settings pages: Appearance, Fonts, Keyboard, Data and MCP. Data settings control NULL display, date/time display, the default page size for newly opened tables and query-history retention. Fonts, theme and Data preferences are saved in `$XDG_CONFIG_HOME/bookie-gpui/settings.json`, window geometry in `window.json` beside it; these paths ignore `BOOKIE_PROFILE`. Saved connections, policy, history and Secret Service credentials still use the shared `bookie-storage` XDG layout described in [storage](../../docs/storage.md).

## Validation

Headless GPUI unit and UI tests cover run-at-cursor targets, keymap chords, export scopes, grid edit staging and saved write audit records (`cargo test --locked -p bookie-gpui`). Native rendering, accessibility and system clipboard need a desktop session and are part of the [ADR 0058](../../docs/decisions/0058-gpui-primary-gtk-historical.md) gate, not this draft's automated coverage.
