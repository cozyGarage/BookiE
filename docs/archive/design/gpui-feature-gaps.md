# GPUI feature gaps vs linux-v0.2.12

Contributor inventory of behaviour present in the in-tree `apps/linux/` surface or shared services that the GPUI preview does not yet expose. Live [known limitations](../../known-limitations.md) keep user-visible GPUI and shared limits; this page is the gap list only ([ADR 0060](../../decisions/0060-erase-gtk-from-live-docs.md)). Live [user guide](../../user-guide.md) and the [root README](../../../README.md) stay GPUI-first; Latest chrome trimmed from those pages is under [user-guide chrome](#linux-v0212-user-guide-chrome).

What GPUI has is described in the [GPUI README](../../../apps/gpui/README.md). Module names are in `crates/app-services` unless a crate is named.

| Feature | Backend entry point (module/function) | In linux-v0.2.12 tree | Tracking issue |
|---|---|---|---|
| Several query tabs per window (GPUI has one Query tab) | `apps/linux` only (`ui/app/workspace_tabs.rs`) | Yes | [#4068](https://github.com/cozyGarage/BookiE/issues/4068) |
| Several connections in one window's sidebar | `window_sessions::WindowSessions` | Yes | [#3715](https://github.com/cozyGarage/BookiE/issues/3715) |
| Restore open tabs after a restart (GPUI keeps only the query draft) | `workspace_state::WorkspaceStore` | Yes | |
| Rename, colour and tag tabs | `tab_mark::TabMark` | Yes | |
| Query results beyond 100,000 rows, streamed and spooled | `interactive_session::open_query_cursor_on_target`, spool in `bookie-results` | Yes | [#4071](https://github.com/cozyGarage/BookiE/issues/4071) |
| Export rows that are not loaded, in any format (GPUI only via Export Tables as CSV) | `export_pages::page_fetcher`, `snapshot_export::SnapshotPages` | Yes | |
| Find and replace in result cells | `grid_replace` | Yes | |
| Conditional cell highlighting | `apps/linux` only (`services/highlight_settings.rs`) | Yes | |
| Table filters remembered across restarts | `apps/linux` only (`services/filter_settings.rs`) | Yes | |
| Auto-refresh a table every 15 seconds | `apps/linux` only (`ui/browse_tab/auto_refresh.rs`) | Yes | |
| Searchable foreign-key value picker | `browse_query::foreign_key_candidates_query` | Yes | [#4070](https://github.com/cozyGarage/BookiE/issues/4070) |
| Other value views: Unix time, UUID styles, JSON in text (GPUI has binary hex, UTF-8 and Base64) | `apps/linux` only (`services/display_as.rs`) | Yes | |
| Image preview in the value viewer | `apps/linux` only (`services/image_preview.rs`) | Yes | |
| Collation choices in the structure editor | `structure_metadata::load_collations` | Yes | |
| Set a sequence's next value | `sequence_value::set_sequence_value` | Yes | |
| Session temporary tables in the sidebar | `interactive_session` (`list_temporary_tables_controlled`) | Yes | [#3783](https://github.com/cozyGarage/BookiE/issues/3783) |
| Function and procedure definitions | `bookie-core` `Connection::routine_definition` (used by MCP) | No | [#4072](https://github.com/cozyGarage/BookiE/issues/4072) |
| Rename SQL snippets (GPUI inserts, saves from the editor, replaces by name and deletes saved ones; there is no rename or in-place body editor) | `snippets::SnippetStore::save`, `delete` | Yes | [#3915](https://github.com/cozyGarage/BookiE/issues/3915) |
| Saved-query folders and rename (GPUI favorites save, load and delete) | `bookie-storage` `SavedQueryLibrary` | Yes | |
| Editor bookmarks | `apps/linux` only (`services/editor_bookmarks.rs`) | Yes | |
| Remembered CSV import column mappings | `apps/linux` only (`services/csv_import_mappings.rs`) | Yes | |
| List and revoke remembered approvals | `bookie-policy` `ApprovalGrants` | Yes | |
| What's new after an upgrade | `release_updates::should_show_whats_new` | Yes | |
| Preferences: NULL display, date format, default page size, confirm before delete, history retention, query timeout, reuse one tab | `preferences::NullDisplayPref`, `DateFormatPref` | Yes | |
| Per-connection connect and query timeouts in the connection form | `dial_identity` (`connect_timeout_secs`) | Yes | |
| Edit existing columns in Structure (type, nullability, default, auto-increment, collation, comment, primary key) | `bookie-core` `sql_ddl` `AlterColumn` | Yes | |
| Create or drop a schema or database, table from CSV, hide a schema | `sidebar_row` actions in `apps/linux` | Yes | |
| Connection groups and tags, filter the list by group or tag | `organization` | Yes | |
| Import options: column mapping, encoding, update on duplicate key, new table, multi-file queue | `csv_import_mappings`, `import_queue` | Yes | |
| Duplicate a row, Set to default, Set to expression in the cell menu | `apps/linux` only (`grid/context_menu`) | Yes | |
| More Copy as formats (UPDATE, DELETE, WHERE, values list, text table, JSON Lines) | `apps/linux` only (`grid/context_menu`) | Yes | [#3668](https://github.com/cozyGarage/BookiE/issues/3668) |
| Query history: Clear all, export, multi-select delete | `history_dialog` in `apps/linux` | Yes | |
| Column chooser checklist, multi-key sort | `apps/linux` only (`grid/column_visibility.rs`) | Yes | |
| Pin results above the next run | `apps/linux` only (`editor/pinned.rs`) | Yes | |
| Desktop entry and MIME types so the OS can open `.sqlite`, `.duckdb`, `.sql` and database URLs with GPUI | `flatpak/com.bookie.linux.desktop` | Yes | |

## linux-v0.2.12-only interface notes

- Split panes and SQL code folding are available. Vim keys are an opt-in preference. Preview tabs are temporary and are not restored after restart; kept tabs are restored. Query history opens in a docked panel.
- Multi-cursor editing is unavailable in the GtkSourceView editor ([#2210](https://github.com/cozyGarage/BookiE/issues/2210)). The GPUI editor has it ([GPUI README](../../../apps/gpui/README.md)).
- Edited connection settings apply only to the selected session ([#3093](https://github.com/cozyGarage/BookiE/issues/3093)). Opening a saved connection whose host, port, database, user, password, socket, encryption, SSH tunnel, authentication method, read-only mode, environment or timeout changed offers to keep the open session or reconnect it. Reconnecting cancels and waits for that connection's running queries, prompts to save or discard its pending row and structure edits, and asks before rolling back an open transaction. Only that connection's tabs and session are closed and restored; other open connections stay active. Name, colour, tags and favourite apply without reconnecting. If activation fails after the previous session closes, its saved workspace remains available to open again.
- The streamed result page budget shared across pages, pins and exports is 256 MiB estimated row payload in the `linux-v0.2.12` app ([ADR 0011](../../decisions/0011-paged-query-results.md)). Widget allocations sit outside that estimate.

## linux-v0.2.12 user-guide chrome

Chrome described here was trimmed from the live [user guide](../../user-guide.md) so that page stays GPUI-first ([ADR 0060](../../decisions/0060-erase-gtk-from-live-docs.md)).

- **Several connections in one window:** open another saved connection while one is open; tabs join the same tab bar labelled with the connection name; the selected tab decides which connection the header and sidebar show; closing the window asks once about unsaved changes in every connection; **Disconnect** closes only the connection in front ([#3715](https://github.com/cozyGarage/BookiE/issues/3715)).
- **CLI launch:** `bookie books.db` or `bookie postgres://user@host:5432/db` opens through the Latest `bookie` binary. GPUI also takes a SQLite or DuckDB file, a `.sql` script or a connection URL as its first argument; the OS file association (desktop entry and MIME types) is not packaged for GPUI yet.
- **Pager defaults:** browse page size 1 to 5,000 rows; Preferences sets the default for a new browse tab.
- **Auto-refresh:** pager toggle refreshes the current page every 15 seconds.
- **Editor chrome:** tab rename/tags and Open Quickly (`Ctrl+P`); **Split** editor; `Ctrl+Shift+[` / `]` code folding; `Ctrl+F2` line bookmarks and jump chords; `Ctrl+E` new SQL tab.
- **Progressive streaming UI:** after a streamed PostgreSQL `SELECT` completes, **Continuous scrolling** loads spool pages into a single scrollable grid (two visible pages within the 64 MiB window and shared page budget); **Retry loading pages** returns to the page view on failure; **Find in all rows**, **Show matching rows**, **Show All Rows Equal/Not Equal to This Value** and **Export all rows** read the encrypted spool; **Compare…** in the editor toolbar compares two complete saved results from the connection (keyed or whole-row).
- **Session mode:** **Session** binds the tab to a dedicated connection; temporary tables appear under **Temporary tables** for PostgreSQL, SQLite and MariaDB when metadata is exposed; **Commit & close session** / **Roll back & close session**; Results/Errors bottom switcher; docked history drawer (`Ctrl+H`); Ctrl+? shortcut window; Jump to Column / Find in Loaded Rows / Results focus chords (`Ctrl+Shift+J`, `Ctrl+Alt+F`, `Ctrl+Alt+G`, `Ctrl+Alt+E`); maximize-results chrome.
